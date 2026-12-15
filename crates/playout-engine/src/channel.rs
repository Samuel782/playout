//! Canale di program: un'uscita, la clip in onda e quella pronta (cue).
//!
//! Flusso tipico: [`Channel::cue`] prepara la clip in pausa sul primo frame,
//! [`Channel::take`] la manda in onda con un taglio netto. Alla fine la clip resta
//! sull'ultimo frame ([`EndAction::Hold`]) o va in nero ([`EndAction::Black`]).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use gst::prelude::*;
use gstreamer as gst;
use playout_core::EndAction;
use playout_core::config::OutputFormat;
use playout_core::slides::Slides;

use crate::deck::Deck;
use crate::live::LiveSource;
use crate::lock;
use crate::output::{Output, ProgramStats, SinkStats};
use crate::outputs::{AudioLevels, OutputTarget};
use crate::player::{Player, PlayerMsg, Segment};

/// Impostazioni di una clip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipOptions {
    pub end_action: EndAction,
    /// Volume della clip (1.0 = invariato).
    pub volume: f64,
    /// Punto d'inizio dall'inizio del file.
    pub start: Duration,
    /// Punto di fine; `None` = fine del file.
    pub end: Option<Duration>,
    /// Ripete il pezzo fra `start` e `end` finché non arriva un altro comando.
    pub looping: bool,
}

impl Default for ClipOptions {
    fn default() -> Self {
        Self {
            end_action: EndAction::Hold,
            volume: 1.0,
            start: Duration::ZERO,
            end: None,
            looping: false,
        }
    }
}

impl From<EndAction> for ClipOptions {
    fn from(end_action: EndAction) -> Self {
        Self {
            end_action,
            ..Self::default()
        }
    }
}

/// Eventi del canale, per la UI o la CLI.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Una clip è pronta per il take.
    Cued {
        path: PathBuf,
        duration: Option<Duration>,
    },
    /// Una clip è andata in onda.
    Taken { path: PathBuf },
    /// La clip in onda è finita.
    Ended { path: PathBuf, action: EndAction },
    /// Errore di una clip (in onda o pronta). Se era in onda, l'uscita va in nero.
    Error { path: PathBuf, message: String },
    /// Una pagina (da 0) non si disegna: in uscita resta quella di prima.
    PageError {
        path: PathBuf,
        page: usize,
        message: String,
    },
    /// Livelli audio del program, ogni [`crate::LEVEL_INTERVAL`].
    Levels(AudioLevels),
}

/// Fotografia dello stato del canale.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    pub on_air: Option<PathBuf>,
    pub cued: Option<PathBuf>,
    pub position: Option<Duration>,
    pub duration: Option<Duration>,
    pub paused: bool,
    pub black: bool,
    /// La clip in onda si mette in pausa. Falso senza clip in onda.
    pub can_pause: bool,
    /// Nella clip in onda si salta a un punto. Falso senza clip in onda.
    pub can_seek: bool,
    /// Pagina (da 0) e totale, se in onda ci sono slide.
    pub slide: Option<(usize, usize)>,
}

/// Una clip aperta, non ancora fra le pronte: vedi [`Channel::prepare`].
pub struct Prepared {
    player: Player,
    end_action: EndAction,
}

struct Clip {
    player: Player,
    end_action: EndAction,
}

struct State {
    current: Option<Clip>,
    cued: Option<Clip>,
    paused: bool,
    black: bool,
}

impl State {
    /// Nasconde il program. Unico punto in cui si va in nero, così `black` resta vero.
    fn cut_to_black(&mut self, output: &Output) {
        output.set_program_visible(false);
        self.black = true;
    }
}

struct Inner {
    format: OutputFormat,
    output: Output,
    state: Mutex<State>,
    events: Sender<Event>,
}

/// Il canale di program. Si può usare da più thread.
#[derive(Clone)]
pub struct Channel {
    inner: Arc<Inner>,
}

impl Channel {
    /// Crea il canale con le sue uscite. L'uscita parte con [`Channel::start`].
    pub fn new(
        format: OutputFormat,
        outputs: Vec<Box<dyn OutputTarget>>,
    ) -> Result<(Self, Receiver<Event>)> {
        crate::init()?;
        let (events, rx) = channel();
        let levels = events.clone();
        let output = Output::new(format, outputs, move |l| {
            let _ = levels.send(Event::Levels(l));
        })?;
        let mut state = State {
            current: None,
            cued: None,
            paused: false,
            black: false,
        };
        state.cut_to_black(&output);
        let inner = Arc::new(Inner {
            format,
            output,
            state: Mutex::new(state),
            events,
        });
        Ok((Self { inner }, rx))
    }

    /// Collega l'uscita a una finestra. Va chiamato prima di [`Channel::start`].
    ///
    /// # Safety
    /// `handle` deve essere un `NSView*` (macOS) o un `HWND` (Windows) valido finché il
    /// canale esiste.
    pub unsafe fn set_window_handle(&self, handle: usize) -> Result<()> {
        // SAFETY: garantito dal chiamante.
        unsafe { self.inner.output.set_window_handle(handle) }
    }

    /// Avvia l'uscita (nero finché non c'è una clip).
    pub fn start(&self) -> Result<()> {
        self.inner
            .output
            .pipeline
            .set_state(gst::State::Playing)
            .context("avvio dell'uscita")?;
        Ok(())
    }

    /// Prepara una clip (video o immagine) per il take. Sostituisce quella già pronta.
    /// Posizione e durata in [`Status`] sono relative a inizio e fine della clip.
    pub fn cue(&self, path: &Path, options: impl Into<ClipOptions>) -> Result<()> {
        let prepared = self.prepare(path, options)?;
        self.install(prepared);
        Ok(())
    }

    /// Apre una clip senza metterla fra le pronte: può richiedere secondi, quindi chi
    /// comanda il canale lo fa senza tenere i suoi lock. La mette a posto [`Channel::install`].
    pub fn prepare(&self, path: &Path, options: impl Into<ClipOptions>) -> Result<Prepared> {
        let o = options.into();
        let segment = Segment {
            start: o.start,
            end: o.end,
            looping: o.looping,
        };
        let end_action = o.end_action;
        let player = Player::open(path, self.inner.format, o.volume, segment, self.on_player())?;
        Ok(Prepared { player, end_action })
    }

    /// Prepara un deck di slide sulla prima pagina. `path` è il file, per eventi e stato.
    pub fn cue_deck(&self, path: &Path, slides: Box<dyn Slides>) -> Result<()> {
        let prepared = self.prepare_deck(path, slides)?;
        self.install(prepared);
        Ok(())
    }

    /// Come [`Channel::prepare`], per un deck.
    pub fn prepare_deck(&self, path: &Path, slides: Box<dyn Slides>) -> Result<Prepared> {
        let player = Player::open_deck(path, slides, self.inner.format, self.on_player())?;
        Ok(Prepared {
            player,
            end_action: EndAction::Hold,
        })
    }

    /// Prepara una sorgente live (una pagina web). `label` sta al posto del percorso.
    /// La sorgente parte subito e si ferma quando la clip si butta.
    pub fn prepare_live(&self, label: &Path, source: Box<dyn LiveSource>) -> Result<Prepared> {
        let player = Player::open_live(label, source, self.inner.format, self.on_player())?;
        Ok(Prepared {
            player,
            end_action: EndAction::Hold,
        })
    }

    /// Mette la clip aperta con `prepare` al posto di quella pronta.
    pub fn install(&self, prepared: Prepared) {
        let Prepared { player, end_action } = prepared;
        self.install_cued(player, end_action);
    }

    /// Porta al canale i messaggi di un player, finché il canale esiste.
    fn on_player(&self) -> impl Fn(u64, PlayerMsg) + Clone + Send + 'static {
        let weak = Arc::downgrade(&self.inner);
        move |id, msg| {
            if let Some(inner) = weak.upgrade() {
                on_player_msg(&inner, id, msg);
            }
        }
    }

    /// Mette `player` fra le clip pronte, al posto di quella di prima.
    fn install_cued(&self, player: Player, end_action: EndAction) {
        let event = Event::Cued {
            path: player.path.clone(),
            duration: player.timing().duration(),
        };
        let old = self.inner.lock().cued.replace(Clip { player, end_action });
        // Si butta fuori dal lock: chiudere una pipeline può richiedere tempo.
        drop(old);
        self.inner.emit(event);
    }

    /// Porta le slide in onda alla pagina `page` (da 0). Torna subito: il frame cambia
    /// appena la pagina è disegnata.
    pub fn page(&self, page: usize) -> Result<()> {
        let st = self.inner.lock();
        st.deck()?.go(page)
    }

    /// Avanti (`delta` > 0) o indietro di `delta` pagine; al primo e all'ultimo resta lì.
    pub fn turn(&self, delta: i64) -> Result<()> {
        let st = self.inner.lock();
        let deck = st.deck()?;
        let last = deck.pages() as i64 - 1;
        deck.go((deck.page() as i64).saturating_add(delta).clamp(0, last) as usize)
    }

    /// Manda in onda la clip pronta, con un taglio.
    pub fn take(&self) -> Result<()> {
        let mut st = self.inner.lock();
        let clip = st.cued.take().context("nessuna clip pronta")?;
        clip.player.play()?;
        let out = &self.inner.output;
        out.set_producer(clip.player.pipeline());
        out.reset_program_stats();
        // Se eravamo in nero, si scopre il program solo al primo frame nuovo: così non
        // riappare per un attimo l'ultimo frame della clip precedente.
        out.show_program_on_next_frame();
        let path = clip.player.path.clone();
        let old = st.current.replace(clip);
        st.paused = false;
        st.black = false;
        drop(st);
        drop(old);
        self.inner.emit(Event::Taken { path });
        Ok(())
    }

    /// Riprende la clip in onda dopo una pausa o un nero.
    pub fn resume(&self) -> Result<()> {
        let mut st = self.inner.lock();
        let clip = st.current.as_ref().context("nessuna clip in onda")?;
        clip.player.play()?;
        self.inner.output.reset_program_stats();
        self.inner.output.set_program_visible(true);
        st.paused = false;
        st.black = false;
        Ok(())
    }

    /// Mette in pausa la clip in onda: in uscita resta il frame corrente.
    pub fn pause(&self) -> Result<()> {
        let mut st = self.inner.lock();
        let clip = st.current.as_ref().context("nessuna clip in onda")?;
        if !clip.player.has_timeline() {
            bail!("questo contributo non si mette in pausa");
        }
        clip.player.pause()?;
        st.paused = true;
        Ok(())
    }

    /// Salta a una posizione della clip in onda.
    pub fn seek(&self, position: Duration) -> Result<()> {
        let st = self.inner.lock();
        let clip = st.current.as_ref().context("nessuna clip in onda")?;
        if !clip.player.has_timeline() {
            bail!("in questo contributo non si salta a un punto");
        }
        clip.player.seek(position)
    }

    /// Va in nero e mette in pausa la clip in onda, che resta caricata.
    pub fn black(&self) -> Result<()> {
        let mut st = self.inner.lock();
        st.cut_to_black(&self.inner.output);
        // Senza timeline (slide) non c'è niente da fermare: in nero si può già cambiare pagina.
        if let Some(clip) = &st.current
            && clip.player.has_timeline()
        {
            clip.player.pause()?;
            st.paused = true;
        }
        Ok(())
    }

    /// Toglie la clip in onda e va in nero.
    pub fn stop(&self) {
        let mut st = self.inner.lock();
        st.cut_to_black(&self.inner.output);
        let old = st.current.take();
        st.paused = false;
        drop(st);
        drop(old);
    }

    /// Volume della clip in onda (1.0 = invariato).
    pub fn set_volume(&self, volume: f64) -> Result<()> {
        self.inner
            .lock()
            .current
            .as_ref()
            .context("nessuna clip in onda")?
            .player
            .set_volume(volume);
        Ok(())
    }

    /// Volume generale del program, per tutte le uscite (1.0 = invariato).
    pub fn set_master_volume(&self, volume: f64) {
        self.inner.output.set_master_volume(volume);
    }

    /// C'è una clip pronta per il take?
    pub fn has_cued(&self) -> bool {
        self.inner.lock().cued.is_some()
    }

    /// Pagina (da 0) e numero di pagine delle slide in onda. A differenza di
    /// [`Channel::status`] non interroga la pipeline.
    pub fn slide(&self) -> Option<(usize, usize)> {
        self.inner.lock().slide()
    }

    pub fn status(&self) -> Status {
        let st = self.inner.lock();
        let timing = st.current.as_ref().map(|c| c.player.timing().clone());
        let mut status = Status {
            on_air: st.current.as_ref().map(|c| c.player.path.clone()),
            cued: st.cued.as_ref().map(|c| c.player.path.clone()),
            paused: st.paused,
            black: st.black,
            can_pause: st.has_timeline(),
            can_seek: st.has_timeline(),
            slide: st.slide(),
            ..Status::default()
        };
        drop(st);
        // Le query passano dalla pipeline: fuori dal lock, per non bloccare il canale.
        if let Some(t) = timing {
            status.position = t.position();
            status.duration = t.duration();
        }
        status
    }

    /// Buffer mostrati e scartati dal sink di ogni uscita, da quando è partita.
    pub fn sink_stats(&self) -> Vec<(String, SinkStats)> {
        self.inner.output.stats()
    }

    /// Frame della clip arrivati all'uscita dall'ultimo take o ripresa.
    pub fn program_stats(&self) -> ProgramStats {
        self.inner.output.program_stats()
    }
}

impl State {
    /// Le slide in onda.
    fn deck(&self) -> Result<&Deck> {
        let clip = self.current.as_ref().context("nessuna clip in onda")?;
        clip.player.deck().context("in onda non ci sono slide")
    }

    /// C'è una clip in onda con la timeline (pausa e seek).
    fn has_timeline(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|c| c.player.has_timeline())
    }

    fn slide(&self) -> Option<(usize, usize)> {
        self.deck().ok().map(|d| (d.page(), d.pages()))
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }
}

fn on_player_msg(inner: &Inner, id: u64, msg: PlayerMsg) {
    let mut st = inner.lock();
    let is_current = st.current.as_ref().is_some_and(|c| c.player.id == id);
    let is_cued = st.cued.as_ref().is_some_and(|c| c.player.id == id);
    match msg {
        PlayerMsg::Eos if is_current => {
            let clip = st.current.as_ref().expect("controllato sopra");
            let (path, action) = (clip.player.path.clone(), clip.end_action);
            if action == EndAction::Black {
                st.cut_to_black(&inner.output);
            }
            drop(st);
            inner.emit(Event::Ended { path, action });
        }
        PlayerMsg::Eos => {}
        PlayerMsg::Error(message) if is_current || is_cued => {
            tracing::error!(clip = id, "{message}");
            let removed = if is_current {
                st.cut_to_black(&inner.output);
                st.paused = false;
                st.current.take()
            } else {
                st.cued.take()
            };
            drop(st);
            let clip = removed.expect("controllato sopra");
            inner.emit(Event::Error {
                path: clip.player.path.clone(),
                message,
            });
        }
        PlayerMsg::PageError(page, message) => {
            let clip = st
                .current
                .iter()
                .chain(&st.cued)
                .find(|c| c.player.id == id);
            let path = clip.map(|c| c.player.path.clone());
            drop(st);
            tracing::error!(clip = id, "pagina {}: {message}", page + 1);
            if let Some(path) = path {
                inner.emit(Event::PageError {
                    path,
                    page,
                    message,
                });
            }
        }
        // Errore durante l'apertura: `cue` lo restituisce già al chiamante.
        PlayerMsg::Error(message) => tracing::warn!(clip = id, "{message}"),
    }
}

/// Il valore da passare a [`Channel::set_window_handle`]: l'`NSView*` (macOS) o l'`HWND`
/// (Windows) di una finestra.
pub fn native_handle(window: &impl raw_window_handle::HasWindowHandle) -> Result<usize> {
    use raw_window_handle::RawWindowHandle;
    let handle = window
        .window_handle()
        .map_err(|e| anyhow::anyhow!("handle della finestra: {e}"))?;
    Ok(match handle.as_raw() {
        RawWindowHandle::AppKit(h) => h.ns_view.as_ptr() as usize,
        RawWindowHandle::Win32(h) => h.hwnd.get() as usize,
        other => anyhow::bail!("finestra non supportata: {other:?}"),
    })
}

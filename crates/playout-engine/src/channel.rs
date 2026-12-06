//! Canale di program: un'uscita, la clip in onda e quella pronta (cue).
//!
//! Flusso tipico: [`Channel::cue`] prepara la clip in pausa sul primo frame,
//! [`Channel::take`] la manda in onda con un taglio netto. Alla fine la clip resta
//! sull'ultimo frame ([`EndAction::Hold`]) o va in nero ([`EndAction::Black`]).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result};
use gst::prelude::*;
use gstreamer as gst;
use playout_core::config::OutputFormat;

use crate::lock;
use crate::output::{Output, OutputSink, ProgramStats, SinkStats};
use crate::player::{Player, PlayerMsg};

/// Cosa succede quando la clip finisce.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum EndAction {
    /// Resta l'ultimo frame.
    #[default]
    Hold,
    /// Si va in nero.
    Black,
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
    /// Crea il canale. L'uscita parte con [`Channel::start`].
    pub fn new(format: OutputFormat, sink: OutputSink) -> Result<(Self, Receiver<Event>)> {
        crate::init()?;
        let output = Output::new(format, &sink)?;
        let (events, rx) = channel();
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
    pub fn cue(&self, path: &Path, end_action: EndAction) -> Result<()> {
        let weak = Arc::downgrade(&self.inner);
        let player = Player::open(path, self.inner.format, move |id, msg| {
            if let Some(inner) = weak.upgrade() {
                on_player_msg(&inner, id, msg);
            }
        })?;
        let event = Event::Cued {
            path: player.path.clone(),
            duration: player.timing().duration(),
        };
        let old = self.inner.lock().cued.replace(Clip { player, end_action });
        drop(old);
        self.inner.emit(event);
        Ok(())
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
        st.current
            .as_ref()
            .context("nessuna clip in onda")?
            .player
            .pause()?;
        st.paused = true;
        Ok(())
    }

    /// Salta a una posizione della clip in onda.
    pub fn seek(&self, position: Duration) -> Result<()> {
        self.inner
            .lock()
            .current
            .as_ref()
            .context("nessuna clip in onda")?
            .player
            .seek(position)
    }

    /// Va in nero e mette in pausa la clip in onda, che resta caricata.
    pub fn black(&self) -> Result<()> {
        let mut st = self.inner.lock();
        st.cut_to_black(&self.inner.output);
        if let Some(clip) = &st.current {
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

    /// C'è una clip pronta per il take?
    pub fn has_cued(&self) -> bool {
        self.inner.lock().cued.is_some()
    }

    pub fn status(&self) -> Status {
        let st = self.inner.lock();
        let timing = st.current.as_ref().map(|c| c.player.timing().clone());
        let mut status = Status {
            on_air: st.current.as_ref().map(|c| c.player.path.clone()),
            cued: st.cued.as_ref().map(|c| c.player.path.clone()),
            paused: st.paused,
            black: st.black,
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

    /// Frame mostrati e scartati dal sink da quando l'uscita è partita.
    pub fn sink_stats(&self) -> SinkStats {
        self.inner.output.stats()
    }

    /// Frame della clip arrivati all'uscita dall'ultimo take o ripresa.
    pub fn program_stats(&self) -> ProgramStats {
        self.inner.output.program_stats()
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
        // Errore durante l'apertura: `cue` lo restituisce già al chiamante.
        PlayerMsg::Error(message) => tracing::warn!(clip = id, "{message}"),
    }
}

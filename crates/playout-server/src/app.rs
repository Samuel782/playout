//! Stato autoritativo: progetto, riproduzione e canale. Tutti i client vedono questo.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError, Weak};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use axum::extract::ws::Utf8Bytes;
use playout_core::Project;
use playout_core::preflight::MediaKind;
use playout_core::project::{self, Id, Item, Media};
use playout_core::section::Section;
use playout_engine::{Channel, ClipOptions, Event, Prepared, WebHost};
use playout_media::pdf::PdfDeck;
use tokio::sync::broadcast;

use crate::Preview;
use crate::protocol::{Command, Msg, Playback, Slide};

/// Ogni quanto si aggiorna la posizione della clip in onda.
const TICK: Duration = Duration::from_millis(250);
/// Intervallo minimo fra due messaggi `levels`.
const LEVELS_EVERY: Duration = Duration::from_millis(100);
/// Messaggi in coda per client: chi resta più indietro riceve un nuovo snapshot.
const QUEUE: usize = 256;

pub(crate) struct App {
    pub dir: PathBuf,
    channel: Channel,
    state: Mutex<State>,
    /// I comandi del canale passano uno alla volta. Si tiene per poco: un cue apre la clip
    /// prima, senza lock, e lo prende solo per installarla.
    playback: Mutex<()>,
    /// Chi sa aprire una pagina web (la CLI sì, l'app ancora no).
    web: OnceLock<Arc<dyn WebHost>>,
    /// Cresce a ogni cue: se ne parte uno nuovo mentre un vecchio si apre, vince il nuovo.
    cue_generation: AtomicU64,
    /// Nei test: il prossimo cue, aperta la clip, aspetta qui (un cue lento).
    #[cfg(test)]
    pub(crate) cue_gate: Mutex<Option<Arc<crate::testing::Gate>>>,
    /// Un ingest alla volta: due upload con lo stesso nome non prendono lo stesso file.
    ingest: Mutex<()>,
    pub events: broadcast::Sender<Utf8Bytes>,
    pub preview: Option<Preview>,
}

/// Cosa si apre per un cue: una pagina web o un file.
enum Cueing {
    Web(String, Option<Section>),
    File((PathBuf, ClipOptions, bool)),
}

struct State {
    project: Project,
    /// Cresce a ogni modifica del progetto.
    rev: u64,
    playback: Playback,
}

impl App {
    pub fn new(
        dir: PathBuf,
        project: Project,
        channel: Channel,
        events: Receiver<Event>,
        preview: Option<Preview>,
    ) -> Arc<Self> {
        let app = Arc::new(Self {
            dir,
            channel,
            state: Mutex::new(State {
                project,
                rev: 0,
                playback: Playback::default(),
            }),
            playback: Mutex::new(()),
            web: OnceLock::new(),
            cue_generation: AtomicU64::new(0),
            #[cfg(test)]
            cue_gate: Mutex::new(None),
            ingest: Mutex::new(()),
            events: broadcast::channel(QUEUE).0,
            preview,
        });
        // I thread tengono un riferimento debole: quando il server si chiude, il canale
        // si chiude con lui.
        let weak = Arc::downgrade(&app);
        std::thread::spawn(move || forward(&weak, events));
        let weak = Arc::downgrade(&app);
        std::thread::spawn(move || tick(&weak));
        app
    }

    /// Da qui in poi i contributi web si aprono con `host`. Una volta sola.
    pub fn set_web_host(&self, host: Arc<dyn WebHost>) {
        let _ = self.web.set(host);
    }

    pub fn project(&self) -> Project {
        self.state().project.clone()
    }

    pub fn snapshot(&self) -> Utf8Bytes {
        let st = self.state();
        Msg::Snapshot {
            rev: st.rev,
            project: &st.project,
            playback: &st.playback,
        }
        .encode()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn publish(&self, msg: &Msg) {
        // Nessun client collegato non è un errore.
        let _ = self.events.send(msg.encode());
    }

    /// Esegue un comando. Può bloccare (preroll, salvataggio): va chiamata fuori da tokio.
    /// Restituisce l'id dell'elemento creato, se il comando ne crea uno.
    pub fn execute(&self, command: Command) -> Result<Option<Id>> {
        let ch = &self.channel;
        match command {
            Command::Cue { item } => self.cue(&item).map(none),
            Command::Take => self.play(|| {
                ch.take()?;
                let mut st = self.state();
                st.playback.on_air = st.playback.cued.take();
                Ok(())
            }),
            Command::Pause => self.play(|| ch.pause()),
            Command::Resume => self.play(|| ch.resume()),
            Command::Seek { ms } => self.play(|| ch.seek(Duration::from_millis(ms))),
            Command::Black => self.play(|| ch.black()),
            Command::Stop => self.play(|| {
                ch.stop();
                self.state().playback.on_air = None;
                Ok(())
            }),
            Command::Turn { delta } => self.slides(|| ch.turn(delta.into())),
            Command::Page { page } => self.slides(|| {
                ch.page(page.checked_sub(1).context("le pagine partono da 1")? as usize)
            }),
            Command::Volume { volume } => self.play(|| {
                if !(0.0..=4.0).contains(&volume) {
                    bail!("volume fra 0 e 4");
                }
                ch.set_volume(volume)
            }),
            Command::AddRoom { name } => self.mutate(|p| Ok(p.add_room(&name))).map(Some),
            Command::AddSession { room, name } => {
                self.mutate(|p| p.add_session(&room, &name)).map(Some)
            }
            Command::AddPanel {
                session,
                name,
                start,
                moderator,
            } => self
                .mutate(|p| p.add_panel(&session, &name, start, moderator))
                .map(Some),
            Command::AddSpeaker {
                panel,
                name,
                role,
                organization,
            } => self
                .mutate(|p| p.add_speaker(&panel, &name, role, organization))
                .map(Some),
            Command::AddWeb { url } => self.mutate(|p| playout_media::add_web(p, &url)).map(Some),
            Command::AddItem { speaker, media } => self
                .mutate(|p| {
                    if p.media(&media).is_none() {
                        bail!("media «{media}» non c'è");
                    }
                    Ok(p.add_item(&speaker, media)?.id.clone())
                })
                .map(Some),
            Command::Next => self.cue_next().map(none),
            Command::AutoNext { on } => self.play(|| {
                self.state().playback.auto_next = on;
                Ok(())
            }),
            Command::Rename { node, name } => self.mutate(|p| p.rename(&node, &name)).map(none),
            Command::SetPanel {
                panel: id,
                start,
                moderator,
            } => self
                .mutate(|p| {
                    let panel = p.panels_mut().find(|x| x.id == id);
                    let panel = panel.with_context(|| format!("panel «{id}» non c'è"))?;
                    panel.start = start;
                    panel.moderator = moderator.filter(|m| !m.trim().is_empty());
                    Ok(())
                })
                .map(none),
            Command::SetSpeaker {
                speaker: id,
                role,
                organization,
            } => self
                .mutate(|p| {
                    let speaker = p.speakers_mut().find(|x| x.id == id);
                    let speaker = speaker.with_context(|| format!("relatore «{id}» non c'è"))?;
                    speaker.role = role.filter(|r| !r.trim().is_empty());
                    speaker.organization = organization.filter(|o| !o.trim().is_empty());
                    Ok(())
                })
                .map(none),
            Command::SetItem {
                item: id,
                in_ms,
                out_ms,
                looping,
                volume,
                end_action,
                section,
            } => self
                .mutate(|p| {
                    let item = p.item_mut(&id)?;
                    (item.in_ms, item.out_ms) = (in_ms, out_ms);
                    (item.looping, item.volume, item.end_action) = (looping, volume, end_action);
                    item.section = section;
                    item.check()
                })
                .map(none),
            Command::Remove { node: id } => {
                // Con il lock dei comandi del canale: in onda e pronto non cambiano intanto.
                let _one = lock(&self.playback);
                let busy = self.busy_items();
                let removed = self.mutate(|p| {
                    let removed = p.remove(&id)?;
                    if busy.iter().any(|b| p.item(b).is_none()) {
                        bail!("non si toglie un contributo in onda o pronto");
                    }
                    Ok(removed)
                })?;
                if let Some(media) = removed {
                    if media.url().is_none() {
                        let _ = std::fs::remove_file(project::media_path(&self.dir, &media));
                    }
                    project::remove_thumbs(&self.dir, &media.id);
                }
                Ok(None)
            }
            Command::Move {
                node: id,
                parent,
                index,
            } => {
                let _one = lock(&self.playback);
                if self.busy_items().contains(&id) {
                    bail!("non si sposta un contributo in onda o pronto");
                }
                self.mutate(|p| p.move_to(&id, &parent, index)).map(none)
            }
        }
    }

    /// Contributi in onda e pronto.
    fn busy_items(&self) -> Vec<Id> {
        let pb = &self.state().playback;
        pb.on_air.iter().chain(&pb.cued).cloned().collect()
    }

    /// Prepara il contributo dopo quello pronto (o in onda); se non c'è niente, il primo.
    fn cue_next(&self) -> Result<()> {
        let next = {
            let st = self.state();
            let pb = &st.playback;
            match pb.cued.as_ref().or(pb.on_air.as_ref()) {
                Some(current) => st.project.next_item(current),
                None => st.project.items().next(),
            }
            .map(|i| i.id.clone())
        };
        self.cue(&next.context("fine del rundown")?)
    }

    /// Comando del canale: uno alla volta, poi tutti ricevono lo stato nuovo.
    fn play(&self, f: impl FnOnce() -> Result<()>) -> Result<Option<Id>> {
        let _one = lock(&self.playback);
        let result = f();
        self.refresh_playback();
        result.map(|()| None)
    }

    /// Cambio di pagina: senza il lock dei comandi, così un cue lento non ferma le slide
    /// in onda. Lo stato esce subito.
    fn slides(&self, f: impl FnOnce() -> Result<()>) -> Result<Option<Id>> {
        f()?;
        let mut st = self.state();
        let slide = self.slide();
        if st.playback.slide != slide {
            st.playback.slide = slide;
            self.publish(&Msg::Playback(&st.playback));
        }
        Ok(None)
    }

    /// Le slide in onda. Va letta con il lock di `state`, così non esce un valore vecchio
    /// dopo uno nuovo.
    fn slide(&self) -> Option<Slide> {
        self.channel.slide().map(|(page, pages)| Slide {
            page: page as u32 + 1,
            pages: pages as u32,
        })
    }

    /// Prepara il contributo. Aprire la clip può richiedere secondi (un disco lento, una
    /// pagina web): si fa senza lock, così nero e stop non aspettano. Il lock dei comandi
    /// serve solo per installarla, e lì si ricontrolla che il cue sia ancora quello giusto.
    fn cue(&self, item: &str) -> Result<()> {
        let generation = self.cue_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let what = {
            let st = self.state();
            let p = &st.project;
            let it = p
                .item(item)
                .with_context(|| format!("contributo «{item}» non c'è"))?;
            let media = p
                .media(&it.media)
                .with_context(|| format!("media «{}» non c'è", it.media))?;
            if let Some(url) = media.url() {
                Cueing::Web(url.to_owned(), it.section.clone())
            } else {
                Cueing::File(self.file_cue(media, it))
            }
        };
        let prepared = match what {
            Cueing::Web(url, section) => self.prepare_web(&url, section)?,
            Cueing::File((path, options, slides)) => {
                if slides {
                    let deck = PdfDeck::open(&path)?;
                    self.channel.prepare_deck(&path, Box::new(deck))?
                } else {
                    self.channel.prepare(&path, options)?
                }
            }
        };
        self.cue_prepared(generation, item, prepared)
    }

    /// Percorso, opzioni e tipo di un contributo con un file.
    fn file_cue(&self, media: &Media, it: &Item) -> (PathBuf, ClipOptions, bool) {
        let options = ClipOptions {
            end_action: it.end_action,
            volume: it.volume,
            start: Duration::from_millis(it.in_ms.unwrap_or(0)),
            end: it.out_ms.map(Duration::from_millis),
            looping: it.looping,
        };
        let slides = media
            .info
            .as_ref()
            .is_some_and(|i| i.kind == MediaKind::Pdf);
        (project::media_path(&self.dir, media), options, slides)
    }

    /// Apre la pagina web `url` come sorgente live. L'indirizzo sta al posto del percorso.
    fn prepare_web(&self, url: &str, section: Option<Section>) -> Result<Prepared> {
        let host = self
            .web
            .get()
            .context("le pagine web non sono ancora supportate in questa app")?;
        self.channel
            .prepare_live(Path::new(url), host.source(url, section)?)
    }

    /// Mette il contributo preparato fra i pronti, se il cue è ancora quello giusto.
    fn cue_prepared(&self, generation: u64, item: &str, prepared: Prepared) -> Result<()> {
        #[cfg(test)]
        {
            let gate = lock(&self.cue_gate).take();
            if let Some(gate) = gate {
                gate.wait();
            }
        }
        // `prepared` si butta dopo il lock: chiudere una pipeline può richiedere tempo.
        let _one = lock(&self.playback);
        if self.cue_generation.load(Ordering::SeqCst) != generation {
            bail!("un cue più recente ha preso il posto di questo");
        }
        if self.state().project.item(item).is_none() {
            bail!("il contributo è stato tolto mentre si preparava");
        }
        self.channel.install(prepared);
        self.state().playback.cued = Some(item.into());
        self.refresh_playback();
        Ok(())
    }

    /// Rilegge lo stato del canale e, se è cambiato, lo manda a tutti. Va chiamata con il
    /// lock `playback`, così gli aggiornamenti escono in ordine.
    fn refresh_playback(&self) {
        let status = self.channel.status();
        let ms = |d: Duration| d.as_millis() as u64;
        let mut st = self.state();
        let old = &st.playback;
        // Il canale può aver tolto una clip da solo (errore): l'id va via con lei.
        let new = Playback {
            on_air: old.on_air.clone().filter(|_| status.on_air.is_some()),
            cued: old.cued.clone().filter(|_| status.cued.is_some()),
            position_ms: status.position.map(ms),
            duration_ms: status.duration.map(ms),
            paused: status.paused,
            black: status.black,
            can_pause: status.can_pause,
            can_seek: status.can_seek,
            slide: self.slide(),
            auto_next: old.auto_next,
        };
        if new != *old {
            st.playback = new;
            self.publish(&Msg::Playback(&st.playback));
        }
    }

    /// Cambia il progetto, lo salva e lo manda a tutti. Se `f` o il salvataggio falliscono,
    /// il progetto resta com'era.
    fn mutate<T>(&self, f: impl FnOnce(&mut Project) -> Result<T>) -> Result<T> {
        let mut st = self.state();
        let mut project = st.project.clone();
        let out = f(&mut project)?;
        project.save(&self.dir)?;
        st.project = project;
        st.rev += 1;
        self.publish(&Msg::Project {
            rev: st.rev,
            project: &st.project,
        });
        Ok(out)
    }

    /// Percorso libero per un upload in arrivo, dentro `media/`.
    pub fn upload_path(&self) -> PathBuf {
        let id = self.state().project.new_id();
        self.dir
            .join(project::MEDIA_DIR)
            .join(format!(".upload-{id}.part"))
    }

    /// Aggiunge alla libreria un file caricato in `tmp`. Lettura e miniatura avvengono
    /// fuori dal lock del progetto: intanto gli altri comandi vanno avanti.
    pub fn ingest_upload(&self, tmp: &Path, name: &str) -> Result<Id> {
        let _one = lock(&self.ingest);
        let mut copy = self.project();
        let id = playout_media::ingest_upload(&self.dir, &mut copy, tmp, name)?;
        let media = copy.media(&id).cloned().context("media appena aggiunto")?;
        self.mutate(|p| {
            if p.media(&id).is_none() {
                p.media.push(media);
            }
            Ok(())
        })?;
        Ok(id)
    }
}

/// Eventi del canale → client.
fn forward(app: &Weak<App>, events: Receiver<Event>) {
    let mut last_levels: Option<Instant> = None;
    for event in events {
        let Some(app) = app.upgrade() else { break };
        match event {
            Event::Levels(l) => {
                if last_levels.is_some_and(|t| t.elapsed() < LEVELS_EVERY) {
                    continue;
                }
                last_levels = Some(Instant::now());
                let db = |v: &[f64]| v.iter().map(|x| x.max(-100.0)).collect();
                app.publish(&Msg::Levels {
                    rms: db(&l.rms),
                    peak: db(&l.peak),
                });
            }
            Event::Ended { .. } => {
                let item = app.state().playback.on_air.clone();
                app.publish(&Msg::Ended {
                    item: item.as_deref(),
                });
                let auto = {
                    let pb = &app.state().playback;
                    pb.auto_next && pb.cued.is_none()
                };
                // Il cue si apre senza lock (e si aggiorna da solo); poi si rilegge lo stato.
                if auto && let Err(e) = app.cue_next() {
                    let message = format!("{e:#}");
                    app.publish(&Msg::ClipError {
                        item: None,
                        message: &message,
                    });
                }
                let _one = lock(&app.playback);
                app.refresh_playback();
            }
            Event::Error { message, .. } => {
                let _one = lock(&app.playback);
                let before = app.state().playback.clone();
                app.refresh_playback();
                let after = app.state().playback.clone();
                let item = if before.on_air != after.on_air {
                    before.on_air
                } else if before.cued != after.cued {
                    before.cued
                } else {
                    None
                };
                app.publish(&Msg::ClipError {
                    item: item.as_deref(),
                    message: &message,
                });
            }
            Event::PageError { page, message, .. } => {
                let item = app.state().playback.on_air.clone();
                let message = format!("pagina {} non si disegna: {message}", page + 1);
                app.publish(&Msg::ClipError {
                    item: item.as_deref(),
                    message: &message,
                });
            }
            // Cue e take li manda già il comando, con l'id del contributo.
            Event::Cued { .. } | Event::Taken { .. } => {}
        }
    }
}

/// Aggiorna la posizione. Se un comando è in corso (es. un cue lungo) salta il giro.
fn tick(app: &Weak<App>) {
    loop {
        std::thread::sleep(TICK);
        let Some(app) = app.upgrade() else { break };
        let _one = match app.playback.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => continue,
        };
        app.refresh_playback();
    }
}

fn none(_: ()) -> Option<Id> {
    None
}

/// Lock anche dopo un panic di un altro thread: lo stato resta usabile.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::testing::{Gate, app};

    /// Esegue un cue su un thread: con un cancello armato resta lì finché non si apre.
    fn cue_on_thread(app: &Arc<App>, item: &str) -> std::thread::JoinHandle<Result<Option<Id>>> {
        let (app, item) = (app.clone(), item.to_owned());
        std::thread::spawn(move || app.execute(Command::Cue { item }))
    }

    fn arm(app: &App) -> Arc<Gate> {
        let gate = Gate::closed();
        *lock(&app.cue_gate) = Some(gate.clone());
        gate
    }

    fn cued(app: &App) -> Option<Id> {
        app.state().playback.cued.clone()
    }

    #[test]
    fn nero_e_stop_non_aspettano_un_cue_lento() {
        let (app, [a, b, _]) = app("lento");
        app.execute(Command::Cue { item: a.clone() }).unwrap();
        app.execute(Command::Take).unwrap();
        let gate = arm(&app);
        let slow = cue_on_thread(&app, &b);
        gate.arrived();

        // Con il cue lento ancora in corso, nero e stop passano subito.
        let t0 = Instant::now();
        app.execute(Command::Black).unwrap();
        assert!(app.state().playback.black);
        app.execute(Command::Stop).unwrap();
        assert!(app.state().playback.on_air.is_none());
        assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());

        gate.open();
        slow.join().unwrap().unwrap();
        assert_eq!(cued(&app), Some(b), "finito di aprirsi, il cue è pronto");
    }

    #[test]
    fn un_cue_piu_recente_vince() {
        let (app, [a, b, _]) = app("recente");
        let gate = arm(&app);
        let old = cue_on_thread(&app, &a);
        gate.arrived();
        // Il cancello è già stato preso dal primo cue: il secondo non aspetta.
        app.execute(Command::Cue { item: b.clone() }).unwrap();

        gate.open();
        let err = old.join().unwrap().unwrap_err();
        assert!(format!("{err:#}").contains("più recente"), "{err:#}");
        assert_eq!(cued(&app), Some(b), "resta il cue più recente");
    }

    fn add_web(app: &App, url: &str) -> Result<Id> {
        Ok(app
            .execute(Command::AddWeb { url: url.into() })?
            .expect("id del media"))
    }

    fn web_item(app: &App, url: &str) -> Id {
        let media = add_web(app, url).unwrap();
        let speaker = app.project().speakers().next().unwrap().id.clone();
        app.execute(Command::AddItem { speaker, media })
            .unwrap()
            .expect("id del contributo")
    }

    #[test]
    fn pagina_web_cue_take_e_stop() {
        let (app, _) = app("web");
        app.set_web_host(Arc::new(crate::testing::FakeWeb::default()));
        let item = web_item(&app, "https://esempio.test/pagina");
        app.execute(Command::Cue { item: item.clone() }).unwrap();
        assert_eq!(cued(&app), Some(item.clone()));
        app.execute(Command::Take).unwrap();
        {
            let st = app.state();
            assert_eq!(st.playback.on_air.as_ref(), Some(&item));
            // Il live non ha timeline.
            assert!(!st.playback.can_pause && !st.playback.can_seek);
        }
        assert!(app.execute(Command::Pause).is_err());
        app.execute(Command::Stop).unwrap();
        assert_eq!(app.state().playback.on_air, None);
    }

    #[test]
    fn la_sezione_del_contributo_arriva_all_host() {
        let (app, _) = app("web-section");
        let web = Arc::new(crate::testing::FakeWeb::default());
        app.set_web_host(web.clone());
        let item = web_item(&app, "https://esempio.test/pagina");
        let set = |section: Option<Section>| {
            app.execute(Command::SetItem {
                item: item.clone(),
                in_ms: None,
                out_ms: None,
                looping: false,
                volume: 1.0,
                end_action: playout_core::EndAction::Hold,
                section,
            })
        };
        // Senza sezione: pagina intera.
        app.execute(Command::Cue { item: item.clone() }).unwrap();
        assert_eq!(*web.last_section.lock().unwrap(), Some(None));
        // Con una sezione: l'host la riceve, e il progetto la tiene.
        let grafico = Section::Element {
            selector: "#grafico".into(),
        };
        set(Some(grafico.clone())).unwrap();
        assert_eq!(
            app.project().item(&item).unwrap().section,
            Some(grafico.clone())
        );
        app.execute(Command::Cue { item: item.clone() }).unwrap();
        assert_eq!(*web.last_section.lock().unwrap(), Some(Some(grafico)));
        // Una sezione non valida non si salva.
        assert!(
            set(Some(Section::Element {
                selector: " ".into()
            }))
            .is_err()
        );
        assert!(
            set(Some(Section::Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 9.0
            }))
            .is_err()
        );
        assert!(app.project().item(&item).unwrap().section.is_some());
        // Si toglie con null.
        set(None).unwrap();
        assert_eq!(app.project().item(&item).unwrap().section, None);
    }

    #[test]
    fn pagina_web_senza_host_e_un_errore() {
        let (app, _) = app("web-no-host");
        let item = web_item(&app, "https://esempio.test/");
        let err = app.execute(Command::Cue { item }).unwrap_err();
        assert!(
            format!("{err:#}").contains("non sono ancora supportate"),
            "{err:#}"
        );
        assert_eq!(cued(&app), None);
    }

    #[test]
    fn indirizzi_web_si_validano_e_non_si_duplicano() {
        let (app, _) = app("web-add");
        assert!(add_web(&app, "/Users/a/clip.mp4").is_err());
        assert!(add_web(&app, "ftp://esempio.test").is_err());
        assert!(add_web(&app, "https://esempio.test/a b").is_err());
        let a = add_web(&app, "https://esempio.test/").unwrap();
        assert_eq!(add_web(&app, " https://esempio.test/ ").unwrap(), a);
        let p = app.project();
        let m = p.media(&a).unwrap();
        assert_eq!(m.url(), Some("https://esempio.test/"));
        assert_eq!(
            m.info.as_ref().map(|i| i.kind),
            Some(MediaKind::Web),
            "{m:?}"
        );
        // Togliere un media web non tocca il disco e funziona.
        app.execute(Command::Remove { node: a.clone() }).unwrap();
        assert!(app.project().media(&a).is_none());
    }

    #[test]
    fn il_contributo_tolto_durante_il_cue() {
        let (app, [a, ..]) = app("tolto");
        let gate = arm(&app);
        let slow = cue_on_thread(&app, &a);
        gate.arrived();
        // Non è ancora né pronto né in onda: togliere il contributo è permesso.
        app.execute(Command::Remove { node: a }).unwrap();

        gate.open();
        let err = slow.join().unwrap().unwrap_err();
        assert!(format!("{err:#}").contains("tolto"), "{err:#}");
        assert_eq!(cued(&app), None);
    }
}

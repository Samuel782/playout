//! Stato autoritativo: progetto, riproduzione e canale. Tutti i client vedono questo.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use axum::extract::ws::Utf8Bytes;
use playout_core::Project;
use playout_core::project::{self, Id};
use playout_engine::{Channel, ClipOptions, Event};
use tokio::sync::broadcast;

use crate::protocol::{Command, Msg, Playback};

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
    /// I comandi del canale passano uno alla volta: un cue lento non si mescola a un take.
    playback: Mutex<()>,
    /// Un ingest alla volta: due upload con lo stesso nome non prendono lo stesso file.
    ingest: Mutex<()>,
    pub events: broadcast::Sender<Utf8Bytes>,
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
            ingest: Mutex::new(()),
            events: broadcast::channel(QUEUE).0,
        });
        // I thread tengono un riferimento debole: quando il server si chiude, il canale
        // si chiude con lui.
        let weak = Arc::downgrade(&app);
        std::thread::spawn(move || forward(&weak, events));
        let weak = Arc::downgrade(&app);
        std::thread::spawn(move || tick(&weak));
        app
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
            Command::Cue { item } => self.play(|| self.cue(&item)),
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
            Command::AddItem { speaker, media } => self
                .mutate(|p| {
                    if p.media(&media).is_none() {
                        bail!("media «{media}» non c'è");
                    }
                    Ok(p.add_item(&speaker, media)?.id.clone())
                })
                .map(Some),
        }
    }

    /// Comando del canale: uno alla volta, poi tutti ricevono lo stato nuovo.
    fn play(&self, f: impl FnOnce() -> Result<()>) -> Result<Option<Id>> {
        let _one = lock(&self.playback);
        let result = f();
        self.refresh_playback();
        result.map(|()| None)
    }

    fn cue(&self, item: &str) -> Result<()> {
        let (path, options) = {
            let st = self.state();
            let p = &st.project;
            let it = p
                .item(item)
                .with_context(|| format!("contributo «{item}» non c'è"))?;
            let media = p
                .media(&it.media)
                .with_context(|| format!("media «{}» non c'è", it.media))?;
            let options = ClipOptions {
                end_action: it.end_action,
                volume: it.volume,
            };
            (project::media_path(&self.dir, media), options)
        };
        self.channel.cue(&path, options)?;
        self.state().playback.cued = Some(item.into());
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

/// Lock anche dopo un panic di un altro thread: lo stato resta usabile.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

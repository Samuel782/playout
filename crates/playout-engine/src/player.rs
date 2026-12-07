//! Pipeline di una clip: decodifica, scala al formato di uscita e manda i frame
//! all'uscita con `intersink`.
//!
//! ```text
//! uridecodebin3 ─ video ─ videoconvertscale (letterbox) ─ caps ─ [imagefreeze] ─ intersink
//!               └ audio ─ audioconvert ─ audioresample ─ caps ─ volume ─ intersink (-audio)
//! ```
//!
//! Flussi in più (secondo audio, sottotitoli) finiscono in un `fakesink`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use gst::prelude::*;
use gstreamer as gst;
use playout_core::config::OutputFormat;

use crate::bus;
use crate::output::{AUDIO_CAPS, audio_producer, raw_caps};

const IMAGE_EXT: &[&str] = &["png", "jpg", "jpeg", "webp", "tif", "tiff", "bmp", "gif"];
const PREROLL_TIMEOUT: Duration = Duration::from_secs(10);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Messaggi dal bus del player verso il canale.
pub(crate) enum PlayerMsg {
    Eos,
    Error(String),
}

/// Il nome della pipeline è anche il nome del producer di `intersink`.
pub(crate) struct Player {
    pub(crate) id: u64,
    pub(crate) path: PathBuf,
    timing: Timing,
}

/// Posizione e durata di un player, interrogabili senza tenere il lock del canale.
#[derive(Clone)]
pub(crate) struct Timing {
    pipeline: gst::Pipeline,
    is_image: bool,
}

impl Timing {
    pub(crate) fn position(&self) -> Option<Duration> {
        self.pipeline
            .query_position::<gst::ClockTime>()
            .map(Duration::from)
    }

    pub(crate) fn duration(&self) -> Option<Duration> {
        if self.is_image {
            return None;
        }
        self.pipeline
            .query_duration::<gst::ClockTime>()
            .map(Duration::from)
    }
}

impl Player {
    /// Crea la pipeline e la porta in pausa sul primo frame. `on_msg` riceve EOS ed errori
    /// da un thread dedicato.
    pub(crate) fn open(
        path: &Path,
        format: OutputFormat,
        volume: f64,
        on_msg: impl Fn(u64, PlayerMsg) + Send + 'static,
    ) -> Result<Self> {
        let path = path
            .canonicalize()
            .with_context(|| format!("file non trovato: {}", path.display()))?;
        let uri = gst::glib::filename_to_uri(&path, None).context("percorso non valido")?;
        let is_image = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| IMAGE_EXT.contains(&e.to_ascii_lowercase().as_str()));

        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let producer = format!("playout-clip-{id}");

        let freeze = if is_image {
            format!("imagefreeze ! video/x-raw,framerate={}/1 ! ", format.fps)
        } else {
            String::new()
        };
        let video = branch(&format!(
            "videoconvertscale add-borders=true n-threads=0 ! {caps} ! {freeze}\
             intersink name=out sync=true producer-name={producer}",
            caps = raw_caps(format),
        ))?;
        // Il ramo audio si crea solo se la clip ha l'audio: un sink senza dati bloccherebbe
        // il preroll (immagini, video muti).
        let audio = format!(
            "audioconvert ! audioresample ! {AUDIO_CAPS} ! volume name=volume volume={volume} \
             ! intersink name=out sync=true producer-name={audio}",
            audio = audio_producer(&producer),
            volume = volume.clamp(0.0, 10.0),
        );

        let decode = gst::ElementFactory::make("uridecodebin3")
            .property("uri", uri.as_str())
            .build()
            .context("uridecodebin3 non disponibile")?;

        let pipeline = gst::Pipeline::with_name(&producer);
        // Stesso orologio dell'uscita: i tempi si convertono con i soli base time.
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        pipeline.add_many([&decode, video.upcast_ref()])?;

        let video_sink = video
            .static_pad("sink")
            .context("ramo video senza ingresso")?;
        let pipeline_weak = pipeline.downgrade();
        decode.connect_pad_added(move |_, pad| {
            let name = pad.name();
            let Some(pipeline) = pipeline_weak.upgrade() else {
                return;
            };
            let result = if name.starts_with("video") && !video_sink.is_linked() {
                pad.link(&video_sink)
                    .map(|_| ())
                    .map_err(anyhow::Error::from)
            } else if name.starts_with("audio") && pipeline.by_name("volume").is_none() {
                attach(&pipeline, pad, &audio)
            } else {
                // Flussi in più: scartati, ma in tempo reale per non bloccare.
                attach(&pipeline, pad, "fakesink sync=true")
            };
            if let Err(e) = result {
                tracing::warn!(pad = %name, "collegamento fallito: {e:#}");
            }
        });

        bus::spawn(
            format!("player-{id}-bus"),
            &pipeline,
            move |msg| match msg.view() {
                gst::MessageView::Eos(_) => on_msg(id, PlayerMsg::Eos),
                gst::MessageView::Error(e) => {
                    on_msg(id, PlayerMsg::Error(bus::text(&e.error(), e.debug())))
                }
                _ => {}
            },
        )?;

        let player = Self {
            id,
            path,
            timing: Timing { pipeline, is_image },
        };
        player.preroll()?;
        Ok(player)
    }

    fn preroll(&self) -> Result<()> {
        self.pipeline()
            .set_state(gst::State::Paused)
            .context("la clip non si apre")?;
        let (res, _, _) = self
            .pipeline()
            .state(gst::ClockTime::try_from(PREROLL_TIMEOUT)?);
        match res {
            Ok(gst::StateChangeSuccess::Success | gst::StateChangeSuccess::NoPreroll) => Ok(()),
            Ok(gst::StateChangeSuccess::Async) => bail!("la clip non è pronta dopo 10 s"),
            Err(_) => bail!("la clip non si apre (formato non supportato?)"),
        }
    }

    pub(crate) fn pipeline(&self) -> &gst::Pipeline {
        &self.timing.pipeline
    }

    pub(crate) fn timing(&self) -> &Timing {
        &self.timing
    }

    pub(crate) fn play(&self) -> Result<()> {
        self.pipeline().set_state(gst::State::Playing)?;
        Ok(())
    }

    pub(crate) fn pause(&self) -> Result<()> {
        self.pipeline().set_state(gst::State::Paused)?;
        Ok(())
    }

    /// Volume della clip (1.0 = invariato). Senza audio non fa niente.
    pub(crate) fn set_volume(&self, volume: f64) {
        if let Some(v) = self.pipeline().by_name("volume") {
            v.set_property("volume", volume.clamp(0.0, 10.0));
        }
    }

    pub(crate) fn seek(&self, position: Duration) -> Result<()> {
        self.pipeline()
            .seek_simple(
                gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                gst::ClockTime::try_from(position)?,
            )
            .context("seek non riuscito")?;
        Ok(())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        bus::stop(self.pipeline());
    }
}

/// Crea un bin da una descrizione, con l'ingresso libero come pad `sink`.
fn branch(description: &str) -> Result<gst::Bin> {
    let bin = gst::parse::bin_from_description(description, true)
        .with_context(|| format!("ramo non valido: {description}"))?;
    // Niente EOS verso l'uscita: alla fine della clip decide il canale (hold o nero).
    if let Some(out) = bin.by_name("out") {
        out.set_property("event-types", gst::Array::new(Vec::<i32>::new()));
    }
    Ok(bin)
}

/// Aggiunge un ramo alla pipeline già avviata e ci collega `pad`.
fn attach(pipeline: &gst::Pipeline, pad: &gst::Pad, description: &str) -> Result<()> {
    let bin = branch(description)?;
    pipeline.add(&bin)?;
    bin.sync_state_with_parent()?;
    pad.link(&bin.static_pad("sink").context("ramo senza ingresso")?)?;
    Ok(())
}

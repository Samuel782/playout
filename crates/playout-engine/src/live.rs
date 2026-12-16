//! Sorgente live: frame che arrivano da fuori (una pagina web catturata) e non da un file.
//!
//! Il motore non sa da dove vengono: chi li produce implementa [`LiveSource`] e riceve un
//! [`LiveFeed`] a cui spingere i frame. Così il motore non dipende da finestre né da API
//! di cattura, e i test usano un feed sintetico.
//!
//! ```text
//! appsrc (BGRA, live) ─ videoconvertscale (bande) ─ caps ─ imagefreeze allow-replace is-live ─ intersink
//! appsrc (F32, live)  ─ audioconvert ─ audioresample ─ caps ─ volume ─ intersink (-audio)
//! ```
//!
//! Il ramo audio c'è solo se la sorgente dice di avere audio ([`LiveSource::has_audio`]).
//!
//! `imagefreeze` ripete l'ultimo frame al ritmo dell'uscita e lo sostituisce quando ne
//! arriva uno nuovo: una pagina ferma non manda frame, e l'uscita non deve restare vuota.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use gst::prelude::*;
use gstreamer as gst;
use playout_core::config::OutputFormat;
use playout_core::section::Section;

use crate::lock;
use crate::output::{AUDIO_CAPS, audio_producer, raw_caps};
use crate::player::no_eos;

/// Quanto si aspetta il primo frame dopo l'avvio della sorgente.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(8);

/// Chi produce frame. Si crea al cue: `start` fa partire la cattura e può tornare subito.
/// Quando si butta la sorgente, la cattura deve fermarsi.
pub trait LiveSource: Send {
    fn start(&mut self, feed: LiveFeed) -> Result<()>;

    /// La sorgente manderà anche audio con [`LiveFeed::push_audio`]. Si chiede prima di
    /// `start`: solo così la pipeline ha il ramo audio.
    fn has_audio(&self) -> bool {
        false
    }
}

/// Chi sa aprire una pagina web come sorgente live (la finestra e la cattura stanno nel
/// programma che ospita il motore: CLI o app). `source` torna subito; la pagina si apre
/// quando il motore avvia la sorgente. Con `section` si mostra solo quella parte.
pub trait WebHost: Send + Sync {
    fn source(&self, url: &str, section: Option<Section>) -> Result<Box<dyn LiveSource>>;
}

#[derive(Default)]
struct Seen {
    first: Mutex<bool>,
    changed: Condvar,
    closed: AtomicBool,
}

/// Dove una [`LiveSource`] spinge i frame. Si clona e si manda fra thread.
#[derive(Clone)]
pub struct LiveFeed {
    src: gst::glib::WeakRef<gst::Element>,
    audio: Option<gst::glib::WeakRef<gst::Element>>,
    seen: Arc<Seen>,
}

impl LiveFeed {
    /// Un frame BGRA, `stride` byte per riga. `false` se il player è chiuso: la sorgente
    /// può smettere. Se la coda è piena il frame più vecchio si scarta.
    pub fn push_bgra(&self, width: u32, height: u32, stride: usize, data: &[u8]) -> bool {
        let Some(src) = self.src.upgrade() else {
            return false;
        };
        let row = width as usize * 4;
        if width == 0
            || height == 0
            || stride < row
            || data.len() < stride * (height as usize - 1) + row
        {
            return true;
        }
        // Righe senza riempimento: è il formato che dichiarano i caps.
        let pixels = if stride == row {
            data[..row * height as usize].to_vec()
        } else {
            let mut tight = Vec::with_capacity(row * height as usize);
            for y in 0..height as usize {
                tight.extend_from_slice(&data[y * stride..y * stride + row]);
            }
            tight
        };
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", "BGRA")
            .field("width", width as i32)
            .field("height", height as i32)
            .field("framerate", gst::Fraction::new(0, 1))
            .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
            .build();
        let sample = gst::Sample::builder()
            .buffer(&gst::Buffer::from_mut_slice(pixels))
            .caps(&caps)
            .build();
        let _flow: gst::FlowReturn = src.emit_by_name("push-sample", &[&sample]);
        let mut first = lock(&self.seen.first);
        if !*first {
            *first = true;
            self.seen.changed.notify_all();
        }
        !self.seen.closed.load(Ordering::Relaxed)
    }
}

impl LiveFeed {
    /// Campioni f32 interleaved. `false` se il player è chiuso o non ha il ramo audio.
    /// Se la coda è piena il campione più vecchio si scarta.
    pub fn push_audio(&self, samples: &[f32], channels: u32, rate: u32) -> bool {
        let Some(src) = self.audio.as_ref().and_then(|a| a.upgrade()) else {
            return false;
        };
        if channels == 0 || rate == 0 || samples.is_empty() {
            return true;
        }
        let mut caps = gst::Caps::builder("audio/x-raw")
            .field("format", "F32LE")
            .field("layout", "interleaved")
            .field("rate", rate as i32)
            .field("channels", channels as i32);
        // Il canale stereo ha la sua posizione; gli altri restano senza.
        caps = match channels {
            1 => caps,
            2 => caps.field("channel-mask", gst::Bitmask::new(0x3)),
            _ => caps.field("channel-mask", gst::Bitmask::new(0)),
        };
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let sample = gst::Sample::builder()
            .buffer(&gst::Buffer::from_mut_slice(bytes))
            .caps(&caps.build())
            .build();
        let _flow: gst::FlowReturn = src.emit_by_name("push-sample", &[&sample]);
        !self.seen.closed.load(Ordering::Relaxed)
    }
}

/// Un player live: tiene la sorgente, che vive quanto lui.
pub(crate) struct Live {
    _source: Box<dyn LiveSource>,
    seen: Arc<Seen>,
}

impl Live {
    /// Crea la pipeline (ferma) e avvia la sorgente; aspetta il primo frame, così al take
    /// c'è già qualcosa da mostrare.
    pub(crate) fn open(
        producer: &str,
        mut source: Box<dyn LiveSource>,
        format: OutputFormat,
    ) -> Result<(Self, gst::Pipeline)> {
        let audio = if source.has_audio() {
            format!(
                " appsrc name=asrc is-live=true do-timestamp=true format=time block=false max-buffers=16 \
                 leaky-type=downstream ! audioconvert ! audioresample ! {AUDIO_CAPS} \
                 ! volume name=volume ! intersink name=aout sync=true producer-name={audio}",
                audio = audio_producer(producer),
            )
        } else {
            String::new()
        };
        let pipeline = gst::parse::launch(&format!(
            "appsrc name=src is-live=true format=time block=false max-buffers=2 \
             leaky-type=downstream caps=video/x-raw,format=BGRA \
             ! videoconvertscale add-borders=true n-threads=0 ! {caps} \
             ! imagefreeze allow-replace=true is-live=true ! video/x-raw,framerate={fps}/1 \
             ! intersink name=out sync=true producer-name={producer}{audio}",
            caps = raw_caps(format),
            fps = format.fps,
        ))
        .context("creazione del player live")?
        .downcast::<gst::Pipeline>()
        .map_err(|_| anyhow!("il player non è una pipeline"))?;
        pipeline.set_property("name", producer);
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        no_eos(&pipeline.by_name("out").context("intersink")?);
        if let Some(aout) = pipeline.by_name("aout") {
            no_eos(&aout);
        }
        let src = pipeline.by_name("src").context("appsrc")?;

        let seen = Arc::new(Seen::default());
        let feed = LiveFeed {
            src: src.downgrade(),
            audio: pipeline.by_name("asrc").map(|a| a.downgrade()),
            seen: seen.clone(),
        };
        // Sorgente e pipeline devono essere vive prima del primo frame.
        pipeline
            .set_state(gst::State::Paused)
            .context("la sorgente live non parte")?;
        source.start(feed)?;
        let live = Self {
            _source: source,
            seen,
        };
        live.wait_first_frame()?;
        Ok((live, pipeline))
    }

    fn wait_first_frame(&self) -> Result<()> {
        let first = lock(&self.seen.first);
        let (first, timeout) = self
            .seen
            .changed
            .wait_timeout_while(first, FIRST_FRAME_TIMEOUT, |f| !*f)
            .unwrap_or_else(|e| e.into_inner());
        if !*first && timeout.timed_out() {
            bail!("la sorgente non manda immagini");
        }
        Ok(())
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        // Prima di chiudere la pipeline: i frame in arrivo trovano l'appsrc già morto.
        self.seen.closed.store(true, Ordering::Relaxed);
    }
}

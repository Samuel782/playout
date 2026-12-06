//! Pipeline di uscita: sempre accesa, a formato fisso.
//!
//! ```text
//! videotestsrc (nero, live) ─┐
//!                            ├─ compositor ─ caps (W×H@fps) ─ queue ─ sink
//! intersrc (program) ─ conv ─┘
//! ```
//!
//! Il nero di base tiene viva l'uscita anche senza clip. Il pad del program si nasconde
//! (alpha 0) per andare in nero; se il program smette di mandare frame, il compositor
//! continua a mostrare l'ultimo ricevuto (hold).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use gst::prelude::*;
use gst_video::prelude::*;
use gstreamer as gst;
use gstreamer_video as gst_video;
use playout_core::config::OutputFormat;

use crate::{bus, lock};

/// Funzione che riceve ogni frame d'uscita (NV12, stride = larghezza).
pub type FrameProbe = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// Dove finisce l'uscita.
#[derive(Clone)]
pub enum OutputSink {
    /// Sink video della piattaforma, da agganciare a una finestra con
    /// [`crate::Channel::set_window_handle`].
    Window,
    /// Nessuna finestra: ogni frame (NV12, stride = larghezza) passa alla funzione.
    /// Per i test e le misure.
    Probe(FrameProbe),
}

/// Frame mostrati e scartati dal sink.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SinkStats {
    pub rendered: u64,
    pub dropped: u64,
}

/// Frame della clip arrivati all'uscita: misura la fluidità vera, perché il compositor
/// ripete l'ultimo frame quando la clip è in ritardo e il sink non se ne accorge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProgramStats {
    pub frames: u64,
    /// Intervallo più lungo fra due frame consecutivi.
    pub max_gap: Duration,
}

#[derive(Default)]
struct ProgramMeter {
    stats: ProgramStats,
    last: Option<Instant>,
}

impl ProgramMeter {
    fn on_frame(&mut self) {
        let now = Instant::now();
        if let Some(last) = self.last {
            self.stats.max_gap = self.stats.max_gap.max(now - last);
        }
        self.last = Some(now);
        self.stats.frames += 1;
    }
}

/// Formato video interno: lo usano sia l'uscita sia i player, così il compositor non
/// converte nulla.
pub(crate) fn raw_caps(format: OutputFormat) -> String {
    format!(
        "video/x-raw,format=NV12,width={},height={},pixel-aspect-ratio=1/1",
        format.width, format.height
    )
}

/// Nome iniziale del producer dell'uscita. Non usiamo `default`: ogni `intersink` appena
/// creato fa `release("default")` e cancellerebbe l'iscrizione del nostro `intersrc`
/// (gst-plugin-inter 0.15), che poi non si aggancia più a nessun player.
const IDLE_PRODUCER: &str = "playout-idle";

pub(crate) struct Output {
    pub(crate) pipeline: gst::Pipeline,
    intersrc: gst::Element,
    program_pad: gst::Pad,
    sink: gst::Element,
    meter: Arc<Mutex<ProgramMeter>>,
    /// Pipeline del player collegato: serve il suo base time per ricalcolare i tempi.
    source: Arc<Mutex<Option<gst::glib::WeakRef<gst::Pipeline>>>>,
    /// Cresce a ogni cambio di visibilità: un reveal in attesa vale solo se è l'ultimo.
    reveal: Arc<AtomicU64>,
}

impl Output {
    pub(crate) fn new(format: OutputFormat, sink: &OutputSink) -> Result<Self> {
        let caps = raw_caps(format);
        let fps = format.fps;
        let frame_ns = 1_000_000_000 / u64::from(fps.max(1));
        let pipeline = gst::parse::launch(&format!(
            "videotestsrc is-live=true pattern=black ! {caps},framerate={fps}/1 ! mix.sink_0 \
             intersrc name=program producer-name={IDLE} ! videoconvertscale add-borders=true ! {caps} ! mix.sink_1 \
             compositor name=mix background=black latency={frame_ns} \
             ! {caps},framerate={fps}/1 ! queue max-size-buffers=3 ! {sink}",
            sink = sink_description(sink),
            IDLE = IDLE_PRODUCER,
        ))
        .context("creazione della pipeline di uscita")?
        .downcast::<gst::Pipeline>()
        .map_err(|_| anyhow::anyhow!("l'uscita non è una pipeline"))?;
        pipeline.set_property("name", "playout-output");
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));

        let by_name = |n: &str| pipeline.by_name(n).with_context(|| format!("{n} mancante"));
        let intersrc = by_name("program")?;
        let sink_el = by_name("sink")?;
        let program_pad = by_name("mix")?
            .static_pad("sink_1")
            .context("pad del program mancante")?;

        if let OutputSink::Probe(f) = sink {
            let f = f.clone();
            sink_el.connect("handoff", false, move |args| {
                if let Ok(buffer) = args[1].get::<gst::Buffer>()
                    && let Ok(map) = buffer.map_readable()
                {
                    f(map.as_slice());
                }
                None
            });
        }

        let source = Arc::new(Mutex::new(None));
        retime_program(&pipeline, &intersrc, source.clone())?;

        let meter = Arc::new(Mutex::new(ProgramMeter::default()));
        let m = meter.clone();
        program_pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            lock(&m).on_frame();
            gst::PadProbeReturn::Ok
        });

        bus::spawn("output-bus".into(), &pipeline, |msg| match msg.view() {
            gst::MessageView::Error(e) => {
                tracing::error!("uscita: {}", bus::text(&e.error(), e.debug()))
            }
            gst::MessageView::Warning(w) => {
                tracing::warn!("uscita: {}", bus::text(&w.error(), w.debug()))
            }
            _ => {}
        })?;

        Ok(Self {
            pipeline,
            intersrc,
            program_pad,
            sink: sink_el,
            meter,
            source,
            reveal: Arc::new(AtomicU64::new(0)),
        })
    }

    /// Mostra (`true`) o nasconde il program. Nascosto = nero.
    /// Annulla anche uno [`Output::show_program_on_next_frame`] ancora in attesa.
    pub(crate) fn set_program_visible(&self, visible: bool) {
        self.reveal.fetch_add(1, Ordering::SeqCst);
        self.program_pad
            .set_property("alpha", if visible { 1.0f64 } else { 0.0 });
    }

    /// Scopre il program quando arriva il prossimo frame sul suo ingresso, a meno che nel
    /// frattempo qualcuno non abbia deciso altro (es. nero subito dopo il take).
    pub(crate) fn show_program_on_next_frame(&self) {
        let ticket = self.reveal.fetch_add(1, Ordering::SeqCst) + 1;
        let reveal = self.reveal.clone();
        self.program_pad
            .add_probe(gst::PadProbeType::BUFFER, move |pad, _| {
                if reveal.load(Ordering::SeqCst) == ticket {
                    pad.set_property("alpha", 1.0f64);
                }
                gst::PadProbeReturn::Remove
            });
    }

    /// Collega il program a un altro player (taglio).
    /// `pipeline` è quella del player: il suo nome è il nome del producer.
    pub(crate) fn set_producer(&self, pipeline: &gst::Pipeline) {
        *lock(&self.source) = Some(pipeline.downgrade());
        self.intersrc.set_property("producer-name", pipeline.name());
    }

    /// # Safety
    /// `handle` deve essere un `NSView*` (macOS) o un `HWND` (Windows) valido per tutta la
    /// vita dell'uscita.
    pub(crate) unsafe fn set_window_handle(&self, handle: usize) -> Result<()> {
        let overlay = self
            .sink
            .dynamic_cast_ref::<gst_video::VideoOverlay>()
            .context("il sink non accetta una finestra esterna")?;
        // SAFETY: garantito dal chiamante.
        unsafe { overlay.set_window_handle(handle) };
        Ok(())
    }

    pub(crate) fn program_stats(&self) -> ProgramStats {
        lock(&self.meter).stats
    }

    /// Azzera le misure del program (a ogni take e ripresa: le pause non sono buchi).
    pub(crate) fn reset_program_stats(&self) {
        *lock(&self.meter) = ProgramMeter::default();
    }

    pub(crate) fn stats(&self) -> SinkStats {
        // Il sink può essere un bin (glimagesink, autovideosink): le statistiche stanno
        // nel primo elemento interno che le espone.
        let has_stats = |e: &gst::Element| e.find_property("stats").is_some();
        let sink = if has_stats(&self.sink) {
            Some(self.sink.clone())
        } else {
            self.sink
                .downcast_ref::<gst::Bin>()
                .and_then(|bin| bin.iterate_recurse().into_iter().flatten().find(has_stats))
        };
        let Some(s) = sink.map(|s| s.property::<gst::Structure>("stats")) else {
            return SinkStats::default();
        };
        SinkStats {
            rendered: s.get("rendered").unwrap_or(0),
            dropped: s.get("dropped").unwrap_or(0),
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        bus::stop(&self.pipeline);
    }
}

/// Porta i tempi dei frame dal player all'uscita.
///
/// `intersrc` lascia i timestamp del player, che sono relativi alla *sua* pipeline: per
/// l'uscita arriverebbero tutti in ritardo e il sink li scarterebbe (QoS). Le due pipeline
/// usano lo stesso orologio, quindi l'istante assoluto di un frame è
/// `base_time_player + running_time_player`, e per l'uscita il running time diventa
/// `quell'istante - base_time_uscita`. Il segmento del player (che cambia con i seek)
/// resta qui e verso l'uscita va un segmento semplice da zero.
fn retime_program(
    pipeline: &gst::Pipeline,
    intersrc: &gst::Element,
    source: Arc<Mutex<Option<gst::glib::WeakRef<gst::Pipeline>>>>,
) -> Result<()> {
    let output = pipeline.downgrade();
    let segment = Mutex::new(gst::FormattedSegment::<gst::ClockTime>::new());
    intersrc
        .static_pad("src")
        .context("intersrc senza uscita")?
        .add_probe(
            gst::PadProbeType::BUFFER | gst::PadProbeType::EVENT_DOWNSTREAM,
            move |_, info| {
                match &mut info.data {
                    Some(gst::PadProbeData::Event(ev)) => {
                        if let gst::EventView::Segment(s) = ev.view() {
                            if let Ok(s) = s.segment().clone().downcast::<gst::ClockTime>() {
                                *lock(&segment) = s;
                            }
                            *ev = gst::event::Segment::new(
                                &gst::FormattedSegment::<gst::ClockTime>::new(),
                            );
                        }
                    }
                    Some(gst::PadProbeData::Buffer(buffer)) => {
                        let player = lock(&source).as_ref().and_then(|w| w.upgrade());
                        let pts = buffer.pts().and_then(|pts| {
                            let player_rt = lock(&segment).to_running_time(pts)?;
                            let output_base = output.upgrade()?.base_time()?;
                            (player?.base_time()? + player_rt).checked_sub(output_base)
                        });
                        let Some(pts) = pts else {
                            return gst::PadProbeReturn::Drop;
                        };
                        let buffer = buffer.make_mut();
                        buffer.set_pts(pts);
                        buffer.set_dts(gst::ClockTime::NONE);
                    }
                    _ => {}
                }
                gst::PadProbeReturn::Ok
            },
        );
    Ok(())
}

fn sink_description(sink: &OutputSink) -> &'static str {
    match sink {
        OutputSink::Probe(_) => "fakesink name=sink sync=true qos=true signal-handoffs=true",
        OutputSink::Window if cfg!(target_os = "macos") => {
            "glimagesink name=sink sync=true force-aspect-ratio=true"
        }
        OutputSink::Window if cfg!(windows) => {
            "d3d11videosink name=sink sync=true force-aspect-ratio=true"
        }
        OutputSink::Window => "autovideosink name=sink sync=true",
    }
}

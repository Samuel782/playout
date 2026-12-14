//! Pipeline di uscita: sempre accesa, a formato fisso.
//!
//! ```text
//! videotestsrc (nero, live) ─────┐
//!                                ├─ compositor ─ caps ─ tee video ─┬─ uscita 1
//! intersrc (program) ─ conv ─────┘                                 ├─ uscita 2 …
//!                                                                  └─ fakesink (ritmo)
//! audiotestsrc (silenzio, live) ─┐
//!                                ├─ audiomixer ─ volume ─ level ─ tee audio ─┬─ …
//! intersrc (program audio) ──────┘                                           └─ fakesink
//! ```
//!
//! Il ritardo fra un comando e l'uscita è la latenza di questa pipeline: la somma dei
//! margini di sorgenti, mixer e sink. Ridurli oltre fa saltare l'audio sotto carico.
//!
//! Nero e silenzio di base tengono viva l'uscita anche senza clip. Il pad del program si
//! nasconde (alpha 0, audio muto) per andare in nero; se il program smette di mandare
//! frame, il compositor continua a mostrare l'ultimo ricevuto (hold).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use gst::prelude::*;
use gst_video::prelude::*;
use gstreamer as gst;
use gstreamer_video as gst_video;
use playout_core::config::OutputFormat;

use crate::outputs::{AudioLevels, LEVEL_INTERVAL, OutputTarget, frame_ns};
use crate::{bus, lock};

/// Frame mostrati e scartati dal sink di un'uscita.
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

/// Quanto un sink di uscita concede all'elaborazione di un frame prima di mostrarlo.
const PROCESSING_DEADLINE: Duration = Duration::from_millis(10);

/// Formato video interno: lo usano sia l'uscita sia i player, così il compositor non
/// converte nulla.
pub(crate) fn raw_caps(format: OutputFormat) -> String {
    format!(
        "video/x-raw,format=NV12,width={},height={},pixel-aspect-ratio=1/1",
        format.width, format.height
    )
}

/// Formato audio interno: tutto il program audio è stereo F32 a 48 kHz.
pub(crate) const AUDIO_CAPS: &str =
    "audio/x-raw,format=F32LE,layout=interleaved,rate=48000,channels=2,channel-mask=(bitmask)0x3";

/// Nome iniziale del producer dell'uscita. Non usiamo `default`: ogni `intersink` appena
/// creato fa `release("default")` e cancellerebbe l'iscrizione del nostro `intersrc`
/// (gst-plugin-inter 0.15), che poi non si aggancia più a nessun player.
const IDLE_PRODUCER: &str = "playout-idle";

/// Nome del producer audio di un player, dato quello video (= nome della pipeline).
pub(crate) fn audio_producer(video: &str) -> String {
    format!("{video}-audio")
}

type Source = Arc<Mutex<Option<gst::glib::WeakRef<gst::Pipeline>>>>;

pub(crate) struct Output {
    pub(crate) pipeline: gst::Pipeline,
    program: gst::Element,
    program_audio: gst::Element,
    program_pad: gst::Pad,
    program_audio_pad: gst::Pad,
    master: gst::Element,
    /// Bin delle uscite, con il loro nome.
    targets: Vec<(String, gst::Bin)>,
    meter: Arc<Mutex<ProgramMeter>>,
    /// Pipeline del player collegato: serve il suo base time per ricalcolare i tempi.
    source: Source,
    /// Cresce a ogni cambio di visibilità: un reveal in attesa vale solo se è l'ultimo.
    reveal: Arc<AtomicU64>,
}

impl Output {
    pub(crate) fn new(
        format: OutputFormat,
        targets: Vec<Box<dyn OutputTarget>>,
        on_levels: impl Fn(AudioLevels) + Send + 'static,
    ) -> Result<Self> {
        if targets.is_empty() {
            bail!("serve almeno un'uscita");
        }
        let caps = raw_caps(format);
        let fps = format.fps;
        let frame_ns = frame_ns(format);
        // Blocchi audio di mezzo frame, e il mixer ne aspetta uno e mezzo: in tutto due
        // frame di margine per l'audio del program che arriva in ritardo.
        let samples = 48_000 / fps.max(1) / 2;
        let block_ns = frame_ns / 2;
        let audio_wait_ns = 2 * frame_ns - block_ns;
        let level_ns = LEVEL_INTERVAL.as_nanos();
        let pipeline = gst::parse::launch(&format!(
            "videotestsrc pattern=black ! {caps},framerate={fps}/1 ! mix.sink_0 \
             intersrc name=program producer-name={IDLE} ! videoconvertscale add-borders=true ! {caps} ! mix.sink_1 \
             compositor name=mix background=black latency={frame_ns} \
             ! {caps},framerate={fps}/1 ! tee name=video allow-not-linked=true \
             video. ! queue max-size-buffers=3 ! fakesink sync=true async=false \
             audiotestsrc is-live=true wave=silence samplesperbuffer={samples} ! {AUDIO} ! amix.sink_0 \
             intersrc name=program_audio producer-name={IDLE_AUDIO} ! audioconvert ! audioresample ! {AUDIO} ! amix.sink_1 \
             audiomixer name=amix latency={audio_wait_ns} output-buffer-duration={block_ns} ! {AUDIO} \
             ! volume name=master ! level name=level interval={level_ns} post-messages=true \
             ! tee name=audio allow-not-linked=true \
             audio. ! queue max-size-time=200000000 ! fakesink sync=true async=false",
            IDLE = IDLE_PRODUCER,
            IDLE_AUDIO = audio_producer(IDLE_PRODUCER),
            AUDIO = AUDIO_CAPS,
        ))
        .context("creazione della pipeline di uscita")?
        .downcast::<gst::Pipeline>()
        .map_err(|_| anyhow::anyhow!("l'uscita non è una pipeline"))?;
        pipeline.set_property("name", "playout-output");
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));

        let by_name = |n: &str| pipeline.by_name(n).with_context(|| format!("{n} mancante"));
        let program = by_name("program")?;
        let program_audio = by_name("program_audio")?;
        let pad = |mixer: &str| {
            by_name(mixer)?
                .static_pad("sink_1")
                .with_context(|| format!("{mixer}: pad del program mancante"))
        };
        let program_pad = pad("mix")?;
        let program_audio_pad = pad("amix")?;

        let mut bins = Vec::new();
        for (i, target) in targets.iter().enumerate() {
            let label = target.label();
            let bin = target
                .build(format)
                .with_context(|| format!("uscita {label}"))?;
            bin.set_property("name", format!("out{i}"));
            pipeline.add(&bin)?;
            for kind in ["video", "audio"] {
                if let Some(input) = bin.static_pad(kind) {
                    let tee = by_name(kind)?
                        .request_pad_simple("src_%u")
                        .context("tee senza uscite libere")?;
                    tee.link(&input)
                        .with_context(|| format!("collegamento {kind} di {label}"))?;
                }
            }
            bins.push((label, bin));
        }

        // Il margine che ogni sink aggiunge alla latenza: di default 20 ms.
        for sink in pipeline.iterate_recurse().into_iter().flatten() {
            if sink.find_property("processing-deadline").is_some() {
                sink.set_property("processing-deadline", PROCESSING_DEADLINE.as_nanos() as u64);
            }
        }

        let source: Source = Arc::new(Mutex::new(None));
        retime_program(&pipeline, &program, source.clone())?;
        retime_program(&pipeline, &program_audio, source.clone())?;

        let meter = Arc::new(Mutex::new(ProgramMeter::default()));
        let m = meter.clone();
        program_pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            lock(&m).on_frame();
            gst::PadProbeReturn::Ok
        });

        bus::spawn("output-bus".into(), &pipeline, move |msg| {
            match msg.view() {
                gst::MessageView::Error(e) => {
                    tracing::error!("uscita: {}", bus::text(&e.error(), e.debug()))
                }
                gst::MessageView::Warning(w) => {
                    tracing::warn!("uscita: {}", bus::text(&w.error(), w.debug()))
                }
                gst::MessageView::Element(e) => {
                    if let Some(levels) = e.structure().and_then(parse_levels) {
                        on_levels(levels);
                    }
                }
                _ => {}
            }
        })?;

        Ok(Self {
            master: by_name("master")?,
            pipeline,
            program,
            program_audio,
            program_pad,
            program_audio_pad,
            targets: bins,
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
        self.program_audio_pad.set_property("mute", !visible);
    }

    /// Scopre il program quando arriva il prossimo frame sul suo ingresso, a meno che nel
    /// frattempo qualcuno non abbia deciso altro (es. nero subito dopo il take).
    pub(crate) fn show_program_on_next_frame(&self) {
        let ticket = self.reveal.fetch_add(1, Ordering::SeqCst) + 1;
        let reveal = self.reveal.clone();
        // L'audio si apre subito: del player precedente non arriva più niente, e aspettare
        // il primo frame farebbe perdere l'inizio dell'audio nuovo.
        self.program_audio_pad.set_property("mute", false);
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
        let name = pipeline.name();
        self.program.set_property("producer-name", &name);
        self.program_audio
            .set_property("producer-name", audio_producer(&name));
    }

    /// Volume generale del program (1.0 = invariato).
    pub(crate) fn set_master_volume(&self, volume: f64) {
        self.master.set_property("volume", volume.clamp(0.0, 10.0));
    }

    /// # Safety
    /// `handle` deve essere un `NSView*` (macOS) o un `HWND` (Windows) valido per tutta la
    /// vita dell'uscita.
    pub(crate) unsafe fn set_window_handle(&self, handle: usize) -> Result<()> {
        let overlay = self
            .targets
            .iter()
            .flat_map(|(_, bin)| bin.iterate_recurse().into_iter().flatten())
            .find_map(|e| e.dynamic_cast::<gst_video::VideoOverlay>().ok())
            .context("nessuna uscita accetta una finestra")?;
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

    /// Statistiche del sink di ogni uscita.
    pub(crate) fn stats(&self) -> Vec<(String, SinkStats)> {
        self.targets
            .iter()
            .map(|(label, bin)| (label.clone(), sink_stats(bin)))
            .collect()
    }
}

/// Il sink può stare dentro altri bin (glimagesink, NDI): le statistiche sono nel primo
/// elemento che le espone.
fn sink_stats(bin: &gst::Bin) -> SinkStats {
    let sink = bin
        .iterate_recurse()
        .into_iter()
        .flatten()
        .find(|e| e.find_property("stats").is_some());
    let Some(s) = sink.map(|s| s.property::<gst::Structure>("stats")) else {
        return SinkStats::default();
    };
    SinkStats {
        rendered: s.get("rendered").unwrap_or(0),
        dropped: s.get("dropped").unwrap_or(0),
    }
}

/// Messaggio `level`: valori per canale, in dB.
fn parse_levels(s: &gst::StructureRef) -> Option<AudioLevels> {
    if s.name() != "level" {
        return None;
    }
    let values = |field: &str| -> Option<Vec<f64>> {
        let array = s.get::<gst::glib::ValueArray>(field).ok()?;
        Some(array.iter().filter_map(|v| v.get::<f64>().ok()).collect())
    };
    Some(AudioLevels {
        rms: values("rms")?,
        peak: values("peak")?,
    })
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
fn retime_program(pipeline: &gst::Pipeline, intersrc: &gst::Element, source: Source) -> Result<()> {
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

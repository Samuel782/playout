//! Uscite del program: finestra, NDI, scheda audio, probe per i test.
//!
//! Ogni uscita costruisce un bin con un ingresso `video` e/o `audio`. L'uscita del canale
//! lo aggancia ai `tee` del program video e audio (vedi [`crate::output`]).

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use gst::prelude::*;
use gstreamer as gst;
use playout_core::config::OutputFormat;

/// Funzione che riceve ogni frame d'uscita (NV12, stride = larghezza).
pub type FrameProbe = Arc<dyn Fn(&[u8]) + Send + Sync>;

/// Funzione che riceve ogni blocco audio d'uscita (F32 stereo interleaved, 48 kHz).
pub type SampleProbe = Arc<dyn Fn(&[f32]) + Send + Sync>;

/// Un'uscita del program.
pub trait OutputTarget: Send {
    /// Nome breve, per log e statistiche.
    fn label(&self) -> String;

    /// Costruisce il bin dell'uscita. Usa [`branch`] per gli ingressi `video` e `audio`.
    fn build(&self, format: OutputFormat) -> Result<gst::Bin>;
}

/// Crea un bin da una descrizione GStreamer. Gli elementi chiamati `video_in` e
/// `audio_in` diventano gli ingressi `video` e `audio` del bin.
pub fn branch(description: &str) -> Result<gst::Bin> {
    let bin = gst::parse::bin_from_description(description, false)
        .with_context(|| format!("uscita non valida: {description}"))?;
    for (element, pad) in [("video_in", "video"), ("audio_in", "audio")] {
        if let Some(e) = bin.by_name(element) {
            let target = e
                .static_pad("sink")
                .with_context(|| format!("{element} senza ingresso"))?;
            let ghost = gst::GhostPad::builder_with_target(&target)?
                .name(pad)
                .build();
            bin.add_pad(&ghost)?;
        }
    }
    Ok(bin)
}

/// Sink video della piattaforma, da agganciare a una finestra con
/// [`crate::Channel::set_window_handle`].
pub struct VideoWindow;

impl OutputTarget for VideoWindow {
    fn label(&self) -> String {
        "finestra".into()
    }

    fn build(&self, _: OutputFormat) -> Result<gst::Bin> {
        let sink = if cfg!(target_os = "macos") {
            "glimagesink force-aspect-ratio=true"
        } else if cfg!(windows) {
            "d3d11videosink force-aspect-ratio=true"
        } else {
            "autovideosink"
        };
        branch(&format!(
            "queue name=video_in max-size-buffers=3 ! {sink} name=sink sync=true"
        ))
    }
}

/// Sorgente NDI con video e audio del program.
pub struct Ndi {
    /// Nome della sorgente (in OBS appare come `MACCHINA (nome)`).
    pub name: String,
}

impl OutputTarget for Ndi {
    fn label(&self) -> String {
        format!("NDI \"{}\"", self.name)
    }

    fn build(&self, format: OutputFormat) -> Result<gst::Bin> {
        if gst::ElementFactory::find("ndisink").is_none() {
            bail!("ndisink non disponibile (plugin NDI di gst-plugins-rs)");
        }
        // Il combiner mette in ogni frame NDI l'audio dello stesso intervallo, e lo
        // aspetta mezzo frame.
        let bin = branch(&format!(
            "queue name=video_in max-size-buffers=3 ! ndisinkcombiner name=comb latency={} \
             ! ndisink name=sink sync=true \
             queue name=audio_in max-size-time=200000000 ! comb.audio",
            frame_ns(format) / 2
        ))?;
        bin.by_name("sink")
            .context("ndisink mancante")?
            .set_property("ndi-name", &self.name);
        Ok(bin)
    }
}

/// Scheda audio fisica.
#[derive(Debug, Clone, Default)]
pub struct AudioDevice {
    /// Nome o id della scheda (vedi [`audio_devices`]); `None` = scheda di default.
    pub device: Option<String>,
    /// Canali della scheda (da 1) su cui vanno sinistro e destro; `None` = 1 e 2.
    pub channels: Option<(u32, u32)>,
    /// Ritardo (positivo) o anticipo (negativo) rispetto alle altre uscite, per allinearla.
    pub offset_ms: i64,
}

impl OutputTarget for AudioDevice {
    fn label(&self) -> String {
        format!("audio \"{}\"", self.device.as_deref().unwrap_or("default"))
    }

    fn build(&self, _: OutputFormat) -> Result<gst::Bin> {
        let device = find_audio_device(self.device.as_deref())?;
        let bin = branch(
            "queue name=audio_in max-size-time=200000000 ! audioconvert name=route \
             ! capsfilter name=layout",
        )?;
        if let Some((l, r)) = self.channels {
            let total = device.channels.max(l).max(r);
            if l == 0 || r == 0 {
                bail!("i canali partono da 1");
            }
            // Una riga per canale della scheda, una colonna per sinistro e destro.
            let matrix =
                (1..=total).map(|ch| gst::Array::new([f32::from(ch == l), f32::from(ch == r)]));
            bin.by_name("route")
                .context("audioconvert mancante")?
                .set_property("mix-matrix", gst::Array::new(matrix));
            let caps = gst::Caps::builder("audio/x-raw")
                .field("channels", total as i32)
                .field("channel-mask", gst::Bitmask::new(0))
                .build();
            bin.by_name("layout")
                .context("capsfilter mancante")?
                .set_property("caps", caps);
        }
        let sink = device
            .device
            .create_element(Some("sink"))
            .context("creazione del sink audio")?;
        sink.set_property("sync", true);
        if self.offset_ms != 0 {
            sink.set_property("ts-offset", self.offset_ms * 1_000_000);
        }
        bin.add(&sink)?;
        bin.by_name("layout")
            .context("capsfilter mancante")?
            .link(&sink)?;
        Ok(bin)
    }
}

/// Nessuna finestra: ogni frame passa alla funzione. Per i test e le misure.
pub struct VideoProbe(pub FrameProbe);

impl OutputTarget for VideoProbe {
    fn label(&self) -> String {
        "probe video".into()
    }

    fn build(&self, _: OutputFormat) -> Result<gst::Bin> {
        let bin = branch(
            "queue name=video_in max-size-buffers=3 \
             ! fakesink name=sink sync=true qos=true signal-handoffs=true",
        )?;
        let f = self.0.clone();
        on_handoff(&bin, move |data| f(data))?;
        Ok(bin)
    }
}

/// Anteprima del program per la UI: JPEG piccoli a pochi frame al secondo. Non rallenta
/// le altre uscite: se la codifica resta indietro, i frame si scartano.
pub struct JpegPreview {
    pub width: u32,
    pub fps: u32,
    /// Riceve ogni JPEG.
    pub on_frame: FrameProbe,
}

impl OutputTarget for JpegPreview {
    fn label(&self) -> String {
        "anteprima".into()
    }

    fn build(&self, format: OutputFormat) -> Result<gst::Bin> {
        let height = (self.width * format.height / format.width.max(1)).max(2) & !1;
        // Prima si tolgono i frame in più, poi si scala: in 4K conta.
        let bin = branch(&format!(
            "queue name=video_in leaky=downstream max-size-buffers=1 \
             ! videorate drop-only=true skip-to-first=true ! video/x-raw,framerate={fps}/1 \
             ! videoscale ! video/x-raw,width={w},height={height},pixel-aspect-ratio=1/1 \
             ! videoconvert ! jpegenc quality=70 \
             ! fakesink name=sink sync=false signal-handoffs=true",
            fps = self.fps.max(1),
            w = self.width,
        ))?;
        let f = self.on_frame.clone();
        on_handoff(&bin, move |data| f(data))?;
        Ok(bin)
    }
}

/// Nessuna scheda: ogni blocco audio passa alla funzione. Per i test.
pub struct AudioProbe(pub SampleProbe);

impl OutputTarget for AudioProbe {
    fn label(&self) -> String {
        "probe audio".into()
    }

    fn build(&self, _: OutputFormat) -> Result<gst::Bin> {
        let bin = branch(
            "queue name=audio_in max-size-time=200000000 \
             ! fakesink name=sink sync=true signal-handoffs=true",
        )?;
        let f = self.0.clone();
        on_handoff(&bin, move |data| {
            // F32 interleaved: i byte vanno riletti come campioni.
            let samples: Vec<f32> = data
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_ne_bytes(*b))
                .collect();
            f(&samples)
        })?;
        Ok(bin)
    }
}

fn on_handoff(bin: &gst::Bin, f: impl Fn(&[u8]) + Send + Sync + 'static) -> Result<()> {
    bin.by_name("sink")
        .context("fakesink mancante")?
        .connect("handoff", false, move |args| {
            if let Ok(buffer) = args[1].get::<gst::Buffer>()
                && let Ok(map) = buffer.map_readable()
            {
                f(map.as_slice());
            }
            None
        });
    Ok(())
}

pub(crate) fn frame_ns(format: OutputFormat) -> u64 {
    1_000_000_000 / u64::from(format.fps.max(1))
}

/// Una scheda audio collegata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub name: String,
    /// Id stabile della scheda, se il sistema lo dà.
    pub id: Option<String>,
    pub channels: u32,
    pub is_default: bool,
}

struct FoundDevice {
    device: gst::Device,
    channels: u32,
}

/// Elenca le schede audio di uscita.
pub fn audio_devices() -> Result<Vec<AudioDeviceInfo>> {
    Ok(list_devices()?.into_iter().map(|(info, _)| info).collect())
}

fn list_devices() -> Result<Vec<(AudioDeviceInfo, gst::Device)>> {
    crate::init()?;
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Audio/Sink"), None);
    monitor.start().context("elenco delle schede audio")?;
    let devices = monitor.devices();
    monitor.stop();
    Ok(devices
        .into_iter()
        .map(|d| {
            let props = d.properties();
            let prop = |k: &str| props.as_ref().and_then(|p| p.get::<String>(k).ok());
            let info = AudioDeviceInfo {
                name: d.display_name().to_string(),
                // macOS: unique-id; Windows (wasapi2): device.id.
                id: prop("unique-id").or_else(|| prop("device.id")),
                channels: d.caps().map_or(2, |c| max_channels(&c)),
                is_default: props
                    .as_ref()
                    .and_then(|p| p.get::<bool>("is-default").ok())
                    .unwrap_or(false),
            };
            (info, d)
        })
        .collect())
}

fn max_channels(caps: &gst::Caps) -> u32 {
    caps.iter()
        .filter_map(|s| s.get::<i32>("channels").ok())
        .max()
        .map_or(2, |c| c.max(1) as u32)
}

fn find_audio_device(wanted: Option<&str>) -> Result<FoundDevice> {
    let devices = list_devices()?;
    let found = match wanted {
        None => devices
            .iter()
            .find(|(i, _)| i.is_default)
            .or(devices.first()),
        Some(w) => devices
            .iter()
            .find(|(i, _)| i.id.as_deref() == Some(w) || i.name.eq_ignore_ascii_case(w))
            .or_else(|| {
                // Basta una parte del nome, se indica una scheda sola.
                let w = w.to_lowercase();
                let mut hits = devices
                    .iter()
                    .filter(|(i, _)| i.name.to_lowercase().contains(&w));
                hits.next().filter(|_| hits.next().is_none())
            }),
    };
    let (info, device) = found.with_context(|| match wanted {
        Some(w) => format!("scheda audio \"{w}\" non trovata (vedi `playout audio-devices`)"),
        None => "nessuna scheda audio".into(),
    })?;
    Ok(FoundDevice {
        device: device.clone(),
        channels: info.channels,
    })
}

/// Livelli audio del program, per canale, in dBFS.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioLevels {
    pub rms: Vec<f64>,
    pub peak: Vec<f64>,
}

/// Intervallo fra due misure dei livelli.
pub const LEVEL_INTERVAL: Duration = Duration::from_millis(50);

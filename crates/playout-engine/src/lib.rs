//! Motore di riproduzione. Per ora (Fase 0) solo l'inizializzazione di GStreamer e un
//! controllo di salute; il canale di program arriva nella Fase 1.

use anyhow::{Context, bail};
use gst::prelude::*;
use gstreamer as gst;

/// Inizializza GStreamer. Si può chiamare più volte.
pub fn init() -> anyhow::Result<()> {
    gst::init().context("inizializzazione di GStreamer")?;
    Ok(())
}

/// Versione di GStreamer caricata a runtime, es. "GStreamer 1.28.9".
pub fn gstreamer_version() -> String {
    gst::version_string().to_string()
}

/// Esito del controllo di salute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthReport {
    pub version: String,
    pub frames: u64,
    /// Elementi opzionali trovati (`true`) o mancanti (`false`).
    pub elements: Vec<(&'static str, bool)>,
}

/// Elementi che useremo nelle prossime fasi; la loro assenza non è un errore ora.
const ELEMENTI_OPZIONALI: &[&str] = &[
    "videotestsrc",
    "decodebin3",
    "videoconvert",
    "compositor",
    "audiomixer",
    "osxaudiosink",
    "wasapi2sink",
    "vtdec",
    "d3d11h264dec",
    "ndisink",
];

/// Fa girare `videotestsrc` per `frames` frame fino a EOS e verifica che arrivino tutti.
pub fn health_check(frames: u64) -> anyhow::Result<HealthReport> {
    init()?;

    let pipeline = gst::parse::launch(&format!(
        "videotestsrc num-buffers={frames} ! video/x-raw,width=320,height=180,framerate=50/1 \
         ! fakesink name=sink signal-handoffs=true sync=false"
    ))
    .context("creazione della pipeline di test")?
    .downcast::<gst::Pipeline>()
    .map_err(|_| anyhow::anyhow!("l'elemento creato non è una pipeline"))?;

    let counter = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let sink = pipeline.by_name("sink").context("fakesink mancante")?;
    {
        let counter = counter.clone();
        sink.connect("handoff", false, move |_| {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            None
        });
    }

    pipeline.set_state(gst::State::Playing)?;
    let bus = pipeline.bus().context("pipeline senza bus")?;
    let result = loop {
        let Some(msg) = bus.timed_pop(gst::ClockTime::from_seconds(10)) else {
            break Err(anyhow::anyhow!("timeout: nessun EOS entro 10 s"));
        };
        match msg.view() {
            gst::MessageView::Eos(_) => break Ok(()),
            gst::MessageView::Error(e) => {
                break Err(anyhow::anyhow!("{} ({:?})", e.error(), e.debug()));
            }
            _ => {}
        }
    };
    pipeline.set_state(gst::State::Null)?;
    result?;

    let got = counter.load(std::sync::atomic::Ordering::Relaxed);
    if got != frames {
        bail!("attesi {frames} frame, ricevuti {got}");
    }

    let elements = ELEMENTI_OPZIONALI
        .iter()
        .map(|&name| (name, gst::ElementFactory::find(name).is_some()))
        .collect();

    tracing::debug!(frames = got, "health check GStreamer ok");
    Ok(HealthReport {
        version: gstreamer_version(),
        frames: got,
        elements,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn videotestsrc_produce_tutti_i_frame() {
        let report = health_check(100).expect("pipeline di test");
        assert_eq!(report.frames, 100);
        assert!(report.version.starts_with("GStreamer 1."));
    }
}

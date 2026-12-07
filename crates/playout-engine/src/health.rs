//! Controllo di salute: verifica che GStreamer giri e quali plugin ci sono.

use anyhow::{Context, bail};
use gst::prelude::*;
use gstreamer as gst;

use crate::{gstreamer_version, init};

/// Esito del controllo di salute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthReport {
    pub version: String,
    /// Elementi opzionali trovati (`true`) o mancanti (`false`).
    pub elements: Vec<(&'static str, bool)>,
    /// Runtime NDI caricabile: `None` se manca proprio il plugin.
    pub ndi_runtime: Option<bool>,
}

/// Elementi del motore e delle uscite.
const ELEMENTI_OPZIONALI: &[&str] = &[
    "uridecodebin3",
    "videoconvertscale",
    "imagefreeze",
    "compositor",
    "intersink",
    "intersrc",
    "glimagesink",
    "d3d11videosink",
    "audiomixer",
    "audiotestsrc",
    "level",
    "osxaudiosink",
    "wasapi2sink",
    "vtdec",
    "d3d11h264dec",
    "ndisink",
    "ndisinkcombiner",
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
                break Err(anyhow::anyhow!(crate::bus::text(&e.error(), e.debug())));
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
        elements,
        ndi_runtime: ndi_runtime(),
    })
}

/// `ndisink` carica il runtime NDI quando passa a READY.
pub fn ndi_runtime() -> Option<bool> {
    init().ok()?;
    let sink = gst::ElementFactory::make("ndisink").build().ok()?;
    let ok = sink.set_state(gst::State::Ready).is_ok();
    let _ = sink.set_state(gst::State::Null);
    Some(ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn videotestsrc_produce_tutti_i_frame() {
        let report = health_check(100).expect("pipeline di test");
        assert!(report.version.starts_with("GStreamer 1."));
    }
}

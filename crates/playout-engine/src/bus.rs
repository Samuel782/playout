//! Thread che leggono i messaggi del bus di una pipeline, fuori dal main loop di GLib.

use anyhow::{Context, Result};
use gst::prelude::*;
use gstreamer as gst;

const STOP: &str = "playout-stop";

/// Legge il bus di `pipeline` su un thread dedicato e passa ogni messaggio a `handle`.
/// Il thread finisce con [`stop`].
pub(crate) fn spawn(
    name: String,
    pipeline: &gst::Pipeline,
    mut handle: impl FnMut(&gst::Message) + Send + 'static,
) -> Result<()> {
    let bus = pipeline.bus().context("pipeline senza bus")?;
    std::thread::Builder::new().name(name).spawn(move || {
        for msg in bus.iter_timed(gst::ClockTime::NONE) {
            if let gst::MessageView::Application(a) = msg.view()
                && a.structure().is_some_and(|s| s.name() == STOP)
            {
                break;
            }
            handle(&msg);
        }
    })?;
    Ok(())
}

/// Ferma il thread del bus e porta la pipeline in NULL.
pub(crate) fn stop(pipeline: &gst::Pipeline) {
    // Prima il messaggio: in NULL il bus va in flushing e lo perderebbe.
    if let Some(bus) = pipeline.bus() {
        let _ = bus.post(gst::message::Application::new(gst::Structure::new_empty(
            STOP,
        )));
    }
    let _ = pipeline.set_state(gst::State::Null);
}

/// Testo leggibile di un errore o avviso del bus: `messaggio (dettagli di debug)`.
pub(crate) fn text(error: &gst::glib::Error, debug: Option<impl std::fmt::Display>) -> String {
    match debug {
        Some(d) => format!("{error} ({d})"),
        None => error.to_string(),
    }
}

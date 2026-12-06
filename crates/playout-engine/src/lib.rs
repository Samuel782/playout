//! Motore di riproduzione basato su GStreamer.
//!
//! Struttura (Fase 1):
//! - una **pipeline di uscita** sempre accesa, a formato fisso, con un `compositor` su sfondo
//!   nero e il sink video (finestra o test);
//! - una **pipeline per ogni clip** ([`player`]) che decodifica, scala al formato di uscita
//!   e passa i frame all'uscita con `intersink` → `intersrc`.
//!
//! Così l'uscita non si ferma mai: cambio clip, seek, errori e pause restano nel player.

mod bus;
mod channel;
mod health;
mod output;
mod player;

use std::sync::{Mutex, MutexGuard};

use anyhow::Context;
use gstreamer as gst;

pub use channel::{Channel, EndAction, Event, Status};
pub use health::{HealthReport, health_check};
pub use output::{FrameProbe, OutputSink, ProgramStats, SinkStats};

/// Inizializza GStreamer. Si può chiamare più volte.
pub fn init() -> anyhow::Result<()> {
    gst::init().context("inizializzazione di GStreamer")?;
    Ok(())
}

/// Versione di GStreamer caricata a runtime, es. "GStreamer 1.28.9".
pub fn gstreamer_version() -> String {
    gst::version_string().to_string()
}

/// Prende un lock anche se un altro thread è andato in panic tenendolo: un panic non deve
/// fermare l'uscita.
pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

//! Motore di riproduzione basato su GStreamer.
//!
//! Struttura:
//! - una **pipeline di uscita** sempre accesa, a formato fisso, con un `compositor` su sfondo
//!   nero, un `audiomixer` su silenzio e le uscite ([`OutputTarget`]: finestra, NDI,
//!   scheda audio, probe);
//! - una **pipeline per ogni clip** ([`player`]) che decodifica, scala al formato di uscita
//!   e passa video e audio all'uscita con `intersink` → `intersrc`.
//!
//! Così l'uscita non si ferma mai: cambio clip, seek, errori e pause restano nel player.

mod bus;
mod channel;
mod deck;
mod health;
mod live;
mod output;
mod outputs;
mod player;

use std::sync::{Mutex, MutexGuard};

use anyhow::Context;
use gstreamer as gst;

pub use channel::{Channel, ClipOptions, Event, Prepared, Status, native_handle};
pub use health::{HealthReport, health_check, ndi_runtime};
pub use live::{LiveFeed, LiveSource, WebHost};
pub use output::{ProgramStats, SinkStats};
pub use outputs::{
    AudioDevice, AudioDeviceInfo, AudioLevels, AudioProbe, FrameProbe, JpegPreview, LEVEL_INTERVAL,
    Ndi, OutputTarget, SampleProbe, VideoProbe, VideoWindow, audio_devices, branch,
};
pub use playout_core::EndAction;
pub use playout_core::slides::Slides;

/// Inizializza GStreamer. Si può chiamare più volte.
pub fn init() -> anyhow::Result<()> {
    static NDI: std::sync::Once = std::sync::Once::new();
    NDI.call_once(find_ndi_runtime);
    gst::init().context("inizializzazione di GStreamer")?;
    Ok(())
}

/// Il plugin NDI cerca il runtime in `NDI_RUNTIME_DIR_V6`, altrimenti fa `dlopen` del solo
/// nome della libreria. Su macOS l'installer di NDI la mette in `/usr/local/lib`, che
/// `dlopen` non guarda: impostiamo noi la variabile.
fn find_ndi_runtime() {
    const DIR: &str = "/usr/local/lib";
    if cfg!(target_os = "macos")
        && std::env::var_os("NDI_RUNTIME_DIR_V6").is_none()
        && std::path::Path::new(DIR).join("libndi.dylib").exists()
    {
        // SAFETY: succede una volta sola, all'inizializzazione del motore, prima di creare
        // pipeline; il plugin legge la variabile solo quando un `ndisink` parte.
        unsafe { std::env::set_var("NDI_RUNTIME_DIR_V6", DIR) };
    }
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

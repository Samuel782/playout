//! Cattura di una finestra del nostro processo (quella con la webview).
//!
//! - macOS: video con ScreenCaptureKit (permesso *Registrazione schermo*), audio dei
//!   processi di WebKit con un process tap di Core Audio (permesso *Registrazione audio
//!   di sistema*, macOS 14.2+).
//! - Windows: Windows.Graphics.Capture, solo video per ora. L'audio arriverà con il
//!   loopback WASAPI per processo (include i processi figli di WebView2).

use std::sync::Arc;
use std::time::Duration;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_tap;
#[cfg(target_os = "windows")]
mod windows;

/// Parametri della cattura.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureConfig {
    /// Dimensione dei frame in uscita, in pixel.
    pub width: u32,
    pub height: u32,
    /// Frame al secondo massimi.
    pub fps: u32,
    /// Cattura anche l'audio (solo macOS per ora).
    pub audio: bool,
}

/// Quale finestra catturare.
#[derive(Debug, Clone)]
pub enum CaptureTarget {
    /// Finestra del processo `pid` con questo titolo esatto (macOS). L'audio si prende
    /// dai processi `audio_pids` (i processi ausiliari di WebKit, vedi
    /// [`crate::webkit_helper_pids`]).
    TitledWindow {
        pid: u32,
        title: String,
        audio_pids: Vec<u32>,
    },
    /// Handle nativo della finestra (HWND su Windows).
    RawHandle(isize),
}

/// Un frame video BGRA. I dati sono validi solo durante la callback.
pub struct VideoFrame<'a> {
    pub width: u32,
    pub height: u32,
    /// Byte per riga (può essere maggiore di `width * 4`).
    pub stride: usize,
    pub data: &'a [u8],
    /// Timestamp di presentazione, se disponibile.
    pub pts: Option<Duration>,
}

/// Riceve i frame. Le callback arrivano su thread del sistema: devono essere veloci.
pub trait FrameSink: Send + Sync + 'static {
    fn on_video(&self, frame: &VideoFrame<'_>);
    /// Campioni f32 interleaved con `channels` canali.
    fn on_audio(&self, _samples: &[f32], _channels: u32, _sample_rate: u32) {}
}

/// Cattura in corso; si ferma con `stop` o quando viene rilasciata.
pub struct Capture {
    #[cfg(target_os = "macos")]
    inner: macos::MacCapture,
    #[cfg(target_os = "windows")]
    inner: windows::WinCapture,
}

impl Capture {
    pub fn start(
        target: &CaptureTarget,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> anyhow::Result<Self> {
        #[cfg(target_os = "macos")]
        return Ok(Self {
            inner: macos::MacCapture::start(target, config, sink)?,
        });
        #[cfg(target_os = "windows")]
        return Ok(Self {
            inner: windows::WinCapture::start(target, config, sink)?,
        });
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = (target, config, sink);
            anyhow::bail!("cattura della finestra non supportata su questa piattaforma");
        }
    }

    pub fn stop(self) -> anyhow::Result<()> {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        return self.inner.stop();
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        Ok(())
    }
}

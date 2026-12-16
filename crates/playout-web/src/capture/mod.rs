//! Cattura di una finestra del nostro processo (quella con la webview).
//!
//! - macOS: video con ScreenCaptureKit (permesso *Registrazione schermo*), audio dei
//!   processi di WebKit con un process tap di Core Audio (permesso *Registrazione audio
//!   di sistema*, macOS 14.2+).
//! - Windows: Windows.Graphics.Capture, solo video per ora. L'audio arriverà con il
//!   loopback WASAPI per processo (include i processi figli di WebView2).

use std::sync::Arc;
use std::time::Duration;

use wry::raw_window_handle::HasWindowHandle;
#[cfg(target_os = "windows")]
use wry::raw_window_handle::RawWindowHandle;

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

/// Quale finestra catturare (e, su macOS, quali processi ascoltare per l'audio).
#[derive(Debug, Clone)]
pub struct CaptureTarget {
    #[cfg(target_os = "macos")]
    window_id: u32,
    #[cfg(target_os = "macos")]
    audio_pids: Vec<u32>,
    #[cfg(target_os = "windows")]
    hwnd: isize,
}

impl CaptureTarget {
    /// La finestra d'uscita che contiene `webview`. Va chiamata dal thread principale,
    /// a pagina caricata: su macOS legge anche i processi di WebKit, che partono con lei.
    pub fn for_webview(
        window: &impl HasWindowHandle,
        webview: &wry::WebView,
    ) -> anyhow::Result<Self> {
        #[cfg(target_os = "macos")]
        {
            use wry::WebViewExtMacOS;
            let _ = window;
            // Solo i processi di WebKit: con il nostro, `MutedWhenTapped` toglierebbe
            // dalle casse anche l'uscita del motore.
            let audio_pids = crate::webkit::helper_pids(webview);
            Ok(Self {
                window_id: webview.ns_window().windowNumber() as u32,
                audio_pids,
            })
        }
        #[cfg(target_os = "windows")]
        {
            let _ = webview;
            match window.window_handle()?.as_raw() {
                RawWindowHandle::Win32(h) => Ok(Self { hwnd: h.hwnd.get() }),
                other => anyhow::bail!("handle di finestra inatteso: {other:?}"),
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = (window, webview);
            anyhow::bail!("cattura della finestra non supportata su questa piattaforma");
        }
    }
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

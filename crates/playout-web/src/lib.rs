//! Pagine web e YouTube in uscita.
//!
//! La pagina gira nella webview di sistema (WKWebView su macOS, WebView2 su Windows),
//! aperta con `wry` in una finestra dedicata alla risoluzione d'uscita. I frame della
//! finestra (e l'audio della pagina, dove possibile) vengono catturati con le API del
//! sistema operativo e passati al motore.
//!
//! Fase 0: solo la cattura e le statistiche, usate dal prototipo `examples/webcap.rs`.

pub mod capture;
pub mod stats;

#[cfg(target_os = "macos")]
mod webkit;
#[cfg(target_os = "macos")]
pub use webkit::{disable_occlusion_throttling, set_window_alpha, webkit_helper_pids};

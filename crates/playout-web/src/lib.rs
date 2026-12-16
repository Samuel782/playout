//! Pagine web e YouTube in uscita.
//!
//! La pagina gira nella webview di sistema (WKWebView su macOS, WebView2 su Windows),
//! aperta con `wry` in una finestra dedicata alla risoluzione d'uscita. I frame della
//! finestra (e l'audio della pagina, dove possibile) vengono catturati con le API del
//! sistema operativo e passati al motore.
//!
//! Fase 0: solo la cattura e le statistiche, usate dal prototipo `examples/webcap.rs`.

pub mod capture;
pub mod section;
pub mod stats;

#[cfg(target_os = "macos")]
mod webkit;

/// Prepara una webview d'uscita: non deve rallentare quando la sua finestra è coperta.
/// Su macOS disattiva il rilevamento dell'occlusione di WebKit; su Windows non serve.
/// Va chiamata dal thread principale.
pub fn prepare_output_webview(webview: &wry::WebView) {
    #[cfg(target_os = "macos")]
    if !webkit::disable_occlusion_throttling(webview) {
        tracing::warn!("questa versione di WebKit non permette di disattivare l'occlusione");
    }
    #[cfg(not(target_os = "macos"))]
    let _ = webview;
}

//! Accesso ai processi ausiliari di WKWebView.
//!
//! WebKit fa girare la pagina in un processo "WebContent" e audio/video in un processo
//! "GPU", entrambi separati dal nostro. Per catturarne l'audio servono i loro pid, che
//! WKWebView espone solo con proprietà private (`_webProcessIdentifier`,
//! `_gpuProcessIdentifier`). Va bene per un'app distribuita fuori dal Mac App Store.

use objc2::msg_send;
use objc2::runtime::AnyObject;
use objc2::sel;
use wry::WebViewExtMacOS;

/// Pid dei processi WebContent e GPU della webview (quelli già avviati).
/// Va chiamata dal thread principale.
pub fn webkit_helper_pids(webview: &wry::WebView) -> Vec<u32> {
    let wk = webview.webview();
    let obj: &AnyObject = &wk;
    let mut pids = Vec::new();
    // SAFETY: controlliamo che il selettore esista prima di chiamarlo; entrambe le
    // proprietà restituiscono un `pid_t`.
    unsafe {
        if obj.class().responds_to(sel!(_webProcessIdentifier)) {
            let pid: i32 = msg_send![obj, _webProcessIdentifier];
            pids.push(pid);
        }
        if obj.class().responds_to(sel!(_gpuProcessIdentifier)) {
            let pid: i32 = msg_send![obj, _gpuProcessIdentifier];
            pids.push(pid);
        }
    }
    pids.into_iter()
        .filter(|&p| p > 0)
        .map(|p| p as u32)
        .collect()
}

/// Impedisce a WebKit di sospendere il rendering quando la finestra è coperta o fuori
/// dallo schermo: la finestra d'uscita non è pensata per essere vista dall'operatore.
/// Restituisce `false` se la proprietà privata non esiste in questa versione di WebKit.
/// Va chiamata dal thread principale.
pub fn disable_occlusion_throttling(webview: &wry::WebView) -> bool {
    let wk = webview.webview();
    let obj: &AnyObject = &wk;
    // SAFETY: controlliamo che il selettore esista; prende un BOOL.
    unsafe {
        if !obj
            .class()
            .responds_to(sel!(_setWindowOcclusionDetectionEnabled:))
        {
            return false;
        }
        let _: () = msg_send![obj, _setWindowOcclusionDetectionEnabled: false];
    }
    true
}

/// Imposta l'opacità della finestra che contiene la webview (0.0–1.0).
/// Va chiamata dal thread principale.
pub fn set_window_alpha(webview: &wry::WebView, alpha: f64) {
    let window = webview.ns_window();
    // SAFETY: setAlphaValue: è un metodo pubblico di NSWindow che prende un CGFloat.
    unsafe {
        let _: () = msg_send![&*window, setAlphaValue: alpha];
    }
}

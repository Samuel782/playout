//! Proprietà private di WKWebView. Vanno bene per un'app distribuita fuori dal Mac App
//! Store, ma vanno ricontrollate a ogni major di macOS.

use objc2::msg_send;
use objc2::runtime::AnyObject;
use objc2::sel;
use wry::WebViewExtMacOS;

/// Pid dei processi WebContent e GPU della webview (quelli già avviati).
///
/// WebKit fa girare la pagina e il suo audio in questi processi, separati dal nostro.
/// Va chiamata dal thread principale.
pub fn helper_pids(webview: &wry::WebView) -> Vec<u32> {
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

/// Impedisce a WebKit di sospendere il rendering quando la finestra è coperta.
/// Restituisce `false` se la proprietà privata non esiste in questa versione di WebKit.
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

//! UI operatore incorporata nel binario (`web/dist`, vedi `build.rs`).

use axum::http::{StatusCode, Uri, header};
use axum::response::{Html, IntoResponse, Response};

#[cfg(ui_built)]
static DIST: include_dir::Dir = include_dir::include_dir!("$CARGO_MANIFEST_DIR/../../web/dist");

/// Un file della UI; i percorsi sconosciuti danno `index.html`.
pub(crate) async fn file(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    #[cfg(ui_built)]
    {
        let found = DIST.get_file(path).or_else(|| DIST.get_file("index.html"));
        if let Some(f) = found {
            let kind = mime(f.path().extension().and_then(|e| e.to_str()));
            // I file in `assets/` hanno l'hash nel nome: si possono tenere in cache.
            let cache = if path.starts_with("assets/") {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            return (
                [(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, cache)],
                f.contents(),
            )
                .into_response();
        }
    }
    let _ = path;
    (
        StatusCode::NOT_FOUND,
        Html(
            "<h1>UI non compilata</h1><p>Compila la UI con <code>cd web &amp;&amp; npm ci \
             &amp;&amp; npm run build</code> e ricompila il server. Intanto c'è la \
             <a href=\"/debug\">pagina di prova</a>.</p>",
        ),
    )
        .into_response()
}

#[cfg_attr(not(ui_built), allow(dead_code))]
fn mime(ext: Option<&str>) -> &'static str {
    match ext {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript",
        Some("css") => "text/css",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("json") => "application/json",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

//! UI operatore incorporata nel binario (`web/dist`, vedi `build.rs`).

use axum::http::{StatusCode, Uri};
use axum::response::{Html, IntoResponse, Response};

/// Un file della UI; i percorsi sconosciuti danno `index.html`.
pub(crate) async fn file(uri: Uri) -> Response {
    embedded::get(uri.path().trim_start_matches('/')).unwrap_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Html(
                "<h1>UI non compilata</h1><p>Compila la UI con <code>cd web &amp;&amp; npm ci \
                 &amp;&amp; npm run build</code> e ricompila il server. Intanto c'è la \
                 <a href=\"/debug\">pagina di prova</a>.</p>",
            ),
        )
            .into_response()
    })
}

#[cfg(ui_built)]
mod embedded {
    use axum::http::header;
    use axum::response::{IntoResponse, Response};

    static DIST: include_dir::Dir = include_dir::include_dir!("$CARGO_MANIFEST_DIR/../../web/dist");

    pub(super) fn get(path: &str) -> Option<Response> {
        let f = DIST
            .get_file(path)
            .or_else(|| DIST.get_file("index.html"))?;
        let kind = mime(f.path().extension().and_then(|e| e.to_str()));
        // I file in `assets/` hanno l'hash nel nome: si possono tenere in cache.
        let cache = if path.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        Some(
            (
                [(header::CONTENT_TYPE, kind), (header::CACHE_CONTROL, cache)],
                f.contents(),
            )
                .into_response(),
        )
    }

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
}

#[cfg(not(ui_built))]
mod embedded {
    pub(super) fn get(_path: &str) -> Option<axum::response::Response> {
        None
    }
}

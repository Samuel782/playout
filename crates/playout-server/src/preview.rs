//! Anteprima del program per la UI: `/program.mjpg` (flusso MJPEG, va in un `<img>`) e
//! `/program.jpg` (ultimo frame).

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use playout_engine::{JpegPreview, OutputTarget};
use tokio::sync::watch;

use crate::app::App;

const BOUNDARY: &str = "frame";

/// Ultimo frame JPEG del program. Si crea prima del canale: [`Preview::output`] va fra le
/// sue uscite, poi si passa al server.
#[derive(Clone)]
pub struct Preview {
    frames: watch::Sender<Bytes>,
}

impl Default for Preview {
    fn default() -> Self {
        Self::new()
    }
}

impl Preview {
    pub fn new() -> Self {
        Self {
            frames: watch::Sender::new(Bytes::new()),
        }
    }

    /// Uscita del canale che riempie l'anteprima: 480 px di larghezza, 10 frame al secondo.
    pub fn output(&self) -> Box<dyn OutputTarget> {
        let frames = self.frames.clone();
        Box::new(JpegPreview {
            width: 480,
            fps: 10,
            on_frame: Arc::new(move |jpeg: &[u8]| {
                frames.send_replace(Bytes::copy_from_slice(jpeg));
            }),
        })
    }
}

fn preview(app: &App) -> Option<&Preview> {
    app.preview.as_ref()
}

pub(crate) async fn jpeg(State(app): State<Arc<App>>) -> Response {
    let Some(p) = preview(&app) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let frame = p.frames.borrow().clone();
    if frame.is_empty() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        frame,
    )
        .into_response()
}

pub(crate) async fn mjpeg(State(app): State<Arc<App>>) -> Response {
    let Some(p) = preview(&app) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut rx = p.frames.subscribe();
    // Il primo frame subito, poi uno per ogni frame nuovo. Un client lento salta frame.
    rx.mark_changed();
    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        // Prima del primo frame del canale il valore è vuoto: non è un JPEG.
        let frame = loop {
            rx.changed().await.ok()?;
            let frame = rx.borrow_and_update().clone();
            if !frame.is_empty() {
                break frame;
            }
        };
        let mut part = format!(
            "--{BOUNDARY}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
            frame.len()
        )
        .into_bytes();
        part.extend_from_slice(&frame);
        part.extend_from_slice(b"\r\n");
        Some((Ok::<_, std::convert::Infallible>(Bytes::from(part)), rx))
    });
    (
        [
            (
                header::CONTENT_TYPE,
                format!("multipart/x-mixed-replace; boundary={BOUNDARY}"),
            ),
            (header::CACHE_CONTROL, "no-store".into()),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

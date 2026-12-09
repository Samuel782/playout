//! Server di controllo di una sala: tiene lo stato autoritativo (progetto e riproduzione) e
//! lo condivide con tutti i client.
//!
//! - `GET /ws`: WebSocket per comandi ed eventi (vedi [`protocol`]).
//! - `POST /media?name=…`: upload di un media nella libreria.
//! - `GET /thumbs/<id>.jpg`: miniatura di un media.
//! - `GET /program.mjpg`, `GET /program.jpg`: anteprima del program (vedi [`Preview`]).
//! - `GET /`: UI operatore (da `web/`, incorporata se compilata); `GET /debug`: pagina di
//!   prova minima.
//!
//! Il server non apre finestre: riceve un [`Channel`] già pronto, così la CLI o l'app
//! decidono le uscite.

mod app;
mod http;
mod preview;
pub mod protocol;
mod ui;
mod ws;

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::response::Html;
use axum::routing::{get, post};
use playout_core::Project;
use playout_engine::{Channel, Event};

use crate::app::App;
pub use crate::preview::Preview;

pub struct Server {
    app: Arc<App>,
}

impl Server {
    /// `project` è quello letto da `dir`; `channel` è già avviato, `events` sono i suoi.
    /// `preview`, se c'è, è già fra le uscite del canale.
    pub fn new(
        dir: impl Into<PathBuf>,
        project: Project,
        channel: Channel,
        events: Receiver<Event>,
        preview: Option<Preview>,
    ) -> Self {
        Self {
            app: App::new(dir.into(), project, channel, events, preview),
        }
    }

    /// Il progetto com'è adesso.
    pub fn project(&self) -> Project {
        self.app.project()
    }

    pub fn router(&self) -> Router {
        Router::new()
            .route("/debug", get(|| async { Html(include_str!("debug.html")) }))
            .route("/ws", get(ws::upgrade))
            .route("/thumbs/{file}", get(http::thumb))
            .route("/program.jpg", get(preview::jpeg))
            .route("/program.mjpg", get(preview::mjpeg))
            .route(
                "/media",
                post(http::upload).layer(DefaultBodyLimit::disable()),
            )
            .fallback(get(ui::file))
            .with_state(self.app.clone())
    }

    /// Serve finché `stop` non finisce. Le connessioni aperte si chiudono quando si chiude
    /// il runtime di tokio.
    pub async fn run(
        self,
        listener: tokio::net::TcpListener,
        stop: impl Future<Output = ()>,
    ) -> std::io::Result<()> {
        tokio::select! {
            result = axum::serve(listener, self.router()) => result,
            () = stop => Ok(()),
        }
    }
}

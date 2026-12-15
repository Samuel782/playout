//! Server di controllo di una sala: tiene lo stato autoritativo (progetto e riproduzione) e
//! lo condivide con tutti i client.
//!
//! - `GET /ws`: WebSocket per comandi ed eventi (vedi [`protocol`]).
//! - `POST /media?name=…`: upload di un media nella libreria.
//! - `GET /thumbs/<id>.jpg`: miniatura di un media.
//! - `GET /pages/<id>/<n>.jpg`: miniatura di una pagina di un deck.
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
#[cfg(test)]
mod testing;
mod ui;
mod ws;

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::Context;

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

    /// Chi apre le pagine web (finestra e cattura): senza, un contributo web non si prepara.
    pub fn set_web_host(&self, host: Arc<dyn playout_engine::WebHost>) {
        self.app.set_web_host(host);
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
            .route("/pages/{id}/{file}", get(http::page))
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

    /// Serve su un thread a parte, con il suo runtime: chi chiama (la finestra di uscita)
    /// resta libero. Quando `stop` finisce si chiudono anche le connessioni e i comandi in
    /// corso, poi gira `done`. Dopo il `join` il server non tiene più il canale.
    pub fn spawn(
        self,
        listener: TcpListener,
        stop: impl Future<Output = ()> + Send + 'static,
        done: impl FnOnce() + Send + 'static,
    ) -> JoinHandle<()> {
        std::thread::spawn(move || {
            let result = tokio::runtime::Runtime::new()
                .context("avvio di tokio")
                .and_then(|rt| {
                    let result = rt.block_on(async {
                        self.run(tokio::net::TcpListener::from_std(listener)?, stop)
                            .await
                    });
                    rt.shutdown_timeout(Duration::from_secs(2));
                    Ok(result?)
                });
            if let Err(e) = result {
                tracing::error!("server: {e:#}");
            }
            done();
        })
    }
}

/// Apre la porta del server: solo su questo computer o, con `lan`, su tutta la rete.
/// Prova `tries` porte a partire da `port`.
pub fn bind(lan: bool, port: u16, tries: u16) -> anyhow::Result<TcpListener> {
    let ip = if lan {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    };
    let last = port.saturating_add(tries.max(1) - 1);
    let listener = (port..=last)
        .find_map(|p| TcpListener::bind(SocketAddr::new(ip, p)).ok())
        .with_context(|| match last == port {
            true => format!("porta {port} occupata?"),
            false => format!("porte {port}–{last} occupate"),
        })?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

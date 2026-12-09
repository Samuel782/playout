//! App desktop di Playout (Tauri). All'avvio mostra la pagina iniziale della UI (scelta del
//! progetto e delle uscite); poi apre il canale e il server dentro l'app e porta la finestra
//! sulla UI operatore servita dal server, la stessa che si apre da un browser.
//!
//! L'uscita fullscreen è una finestra a parte, senza webview: se la UI si blocca, l'uscita
//! continua.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use playout_core::config::OutputFormat;
use playout_core::{Config, Project};
use playout_engine::{Channel, Ndi, OutputTarget, VideoWindow};
use playout_server::{Preview, Server};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, RunEvent, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::Notify;

const PROGRAM: &str = "program";

/// Progetto aperto: canale, server e indirizzo della UI.
struct Running {
    dir: PathBuf,
    url: String,
    channel: Channel,
    stop: Arc<Notify>,
}

#[derive(Default)]
struct Session(Mutex<Option<Running>>);

/// Errori verso la UI: testo leggibile.
type CmdResult<T> = Result<T, String>;

fn text(e: anyhow::Error) -> String {
    format!("{e:#}")
}

#[derive(Serialize)]
struct Screen {
    index: usize,
    name: String,
    width: u32,
    height: u32,
}

#[derive(Serialize)]
struct StartInfo {
    /// Ultimo progetto aperto.
    recent: Option<String>,
    /// Formato e nome NDI di default, dalla configurazione.
    format: String,
    ndi_name: String,
}

#[derive(Deserialize)]
struct Options {
    /// Schermo dell'uscita fullscreen; `None` = nessuna finestra.
    screen: Option<usize>,
    /// Finestra normale invece del fullscreen (per le prove).
    windowed: bool,
    /// Nome dell'uscita NDI, se c'è.
    ndi: Option<String>,
    /// Accetta altri operatori dalla rete locale.
    lan: bool,
}

#[tauri::command]
fn start_info() -> StartInfo {
    let config = config();
    StartInfo {
        recent: recent_file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| Path::new(s).join("project.json").is_file()),
        format: config.output.to_string(),
        ndi_name: config.ndi.name,
    }
}

#[tauri::command]
fn screens(app: AppHandle) -> CmdResult<Vec<Screen>> {
    let monitors = app.available_monitors().map_err(|e| e.to_string())?;
    Ok(monitors
        .iter()
        .enumerate()
        .map(|(index, m)| Screen {
            index,
            name: m
                .name()
                .cloned()
                .unwrap_or_else(|| format!("Schermo {}", index + 1)),
            width: m.size().width,
            height: m.size().height,
        })
        .collect())
}

#[tauri::command]
async fn pick_folder(app: AppHandle) -> Option<String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog().file().pick_folder(move |folder| {
        let _ = tx.send(folder);
    });
    let folder = rx.await.ok().flatten()?;
    Some(folder.into_path().ok()?.display().to_string())
}

/// Crea `<parent>/<name>.playout` e restituisce il percorso.
#[tauri::command]
fn create_project(parent: String, name: String, format: String) -> CmdResult<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("serve un nome per l'evento".into());
    }
    let format: OutputFormat = format.parse().map_err(text)?;
    let dir = Path::new(&parent).join(format!("{name}.playout"));
    Project::create(&dir, name, format).map_err(text)?;
    Ok(dir.display().to_string())
}

/// Apre il progetto con le uscite scelte e restituisce l'indirizzo della UI.
#[tauri::command]
async fn open_project(
    app: AppHandle,
    session: tauri::State<'_, Session>,
    dir: String,
    options: Options,
) -> CmdResult<String> {
    let mut running = session.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = running.as_ref() {
        if r.dir == Path::new(&dir) {
            return Ok(r.url.clone());
        }
        return Err("c'è già un progetto aperto: chiudi l'app per cambiarlo".into());
    }
    let r = open(&app, PathBuf::from(dir), options).map_err(text)?;
    let url = r.url.clone();
    *running = Some(r);
    Ok(url)
}

fn open(app: &AppHandle, dir: PathBuf, options: Options) -> Result<Running> {
    let config = config();
    let project = Project::load(&dir)?;
    let format = project.format;
    let listener = bind(options.lan, config.server_port)?;
    let port = listener.local_addr()?.port();

    let preview = Preview::new();
    let mut targets: Vec<Box<dyn OutputTarget>> = vec![preview.output()];
    let window = match options.screen {
        Some(screen) => Some(program_window(app, screen, options.windowed)?),
        None => None,
    };
    if window.is_some() {
        targets.push(Box::new(VideoWindow));
    }
    if let Some(name) = options.ndi.filter(|n| !n.trim().is_empty()) {
        targets.push(Box::new(Ndi { name }));
    }
    let (channel, events) = Channel::new(format, targets)?;
    if let Some(w) = &window {
        let handle = native_handle(w)?;
        // SAFETY: la finestra di uscita non si chiude finché l'app non spegne il canale.
        unsafe { channel.set_window_handle(handle)? };
    }
    channel.start()?;

    let server = Server::new(&dir, project, channel.clone(), events, Some(preview));
    let stop = Arc::new(Notify::new());
    let server_stop = stop.clone();
    tauri::async_runtime::spawn(async move {
        let result = match tokio::net::TcpListener::from_std(listener) {
            Ok(l) => server.run(l, server_stop.notified()).await,
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            tracing::error!("server: {e}");
        }
    });
    if let Some(f) = recent_file() {
        let _ = std::fs::create_dir_all(f.parent().expect("file in una cartella"));
        let _ = std::fs::write(f, dir.display().to_string());
    }
    Ok(Running {
        dir,
        url: format!("http://127.0.0.1:{port}/"),
        channel,
        stop,
    })
}

/// Porta del server: quella della configurazione o una delle 10 dopo, se è occupata.
fn bind(lan: bool, port: u16) -> Result<std::net::TcpListener> {
    let ip = if lan {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    };
    for p in port..port.saturating_add(10) {
        if let Ok(l) = std::net::TcpListener::bind(SocketAddr::new(ip, p)) {
            l.set_nonblocking(true)?;
            return Ok(l);
        }
    }
    bail!("porte {port}–{} occupate", port.saturating_add(9))
}

/// Finestra dell'uscita, senza webview: fullscreen sullo schermo scelto o normale.
fn program_window(app: &AppHandle, screen: usize, windowed: bool) -> Result<tauri::Window> {
    let monitors = app.available_monitors()?;
    let monitor = monitors
        .get(screen)
        .with_context(|| format!("schermo {} non trovato", screen + 1))?;
    let scale = monitor.scale_factor();
    let (pos, size) = (monitor.position(), monitor.size());
    let builder = tauri::window::WindowBuilder::new(app, PROGRAM).title("Playout — program");
    let window = if windowed {
        builder.inner_size(1280.0, 720.0).build()?
    } else {
        // Prima sullo schermo giusto, poi a tutto schermo su quello.
        let window = builder
            .position(f64::from(pos.x) / scale, f64::from(pos.y) / scale)
            .inner_size(
                f64::from(size.width) / scale,
                f64::from(size.height) / scale,
            )
            .decorations(false)
            .build()?;
        window.set_fullscreen(true)?;
        window.set_cursor_visible(false)?;
        window
    };
    Ok(window)
}

fn native_handle(window: &tauri::Window) -> Result<usize> {
    let handle = window
        .window_handle()
        .map_err(|e| anyhow::anyhow!("handle della finestra: {e}"))?;
    Ok(match handle.as_raw() {
        RawWindowHandle::AppKit(h) => h.ns_view.as_ptr() as usize,
        RawWindowHandle::Win32(h) => h.hwnd.get() as usize,
        other => bail!("finestra non supportata: {other:?}"),
    })
}

fn config() -> Config {
    Config::default_path()
        .and_then(|p| Config::load(&p).ok())
        .unwrap_or_default()
}

/// File con l'ultimo progetto aperto, accanto alla configurazione.
fn recent_file() -> Option<PathBuf> {
    Some(Config::default_path()?.parent()?.join("recent.txt"))
}

/// Ferma server e canale prima che le finestre si chiudano.
fn shutdown(app: &AppHandle) {
    let session = app.state::<Session>();
    let running = session.0.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(r) = running {
        r.stop.notify_one();
        r.channel.shutdown();
    }
}

fn main() {
    playout_core::logging::init();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Session::default())
        .invoke_handler(tauri::generate_handler![
            start_info,
            screens,
            pick_folder,
            create_project,
            open_project
        ])
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == PROGRAM {
                    // L'uscita si chiude solo con l'app.
                    api.prevent_close();
                } else {
                    shutdown(window.app_handle());
                    window.app_handle().exit(0);
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("avvio dell'app");
    app.run(|app, event| {
        if let RunEvent::ExitRequested { .. } = event {
            shutdown(app);
        }
    });
}

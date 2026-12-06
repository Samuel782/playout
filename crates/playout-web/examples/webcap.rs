//! Prototipo della Fase 0: apre una pagina nella webview di sistema e la cattura.
//!
//! ```text
//! cargo run -p playout-web --example webcap                       # pagina di test
//! cargo run -p playout-web --example webcap -- --placement offscreen
//! cargo run -p playout-web --example webcap -- --url https://example.com --seconds 20
//! ```
//!
//! Stampa ogni secondo gli fps catturati, il buco massimo tra due frame e il livello
//! audio, più gli fps che la pagina stessa dichiara (per capire se è il sistema a
//! rallentare la pagina o la cattura a perdere frame). Alla fine dà un esito.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::{Parser, ValueEnum};
use playout_web::capture::{Capture, CaptureConfig, CaptureTarget, FrameSink, VideoFrame};
use playout_web::stats::{CaptureStats, StatsSummary};
use tao::dpi::{PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Window, WindowBuilder};
use wry::WebViewBuilder;

const TEST_PAGE: &str = include_str!("test_page.html");

#[derive(Parser)]
#[command(about = "Prova webview di sistema + cattura della finestra")]
struct Args {
    /// Pagina da aprire (default: pagina di test con animazione e tono a 440 Hz).
    #[arg(long)]
    url: Option<String>,
    /// Dimensione d'uscita in pixel.
    #[arg(long, default_value_t = 1920)]
    width: u32,
    #[arg(long, default_value_t = 1080)]
    height: u32,
    #[arg(long, default_value_t = 50)]
    fps: u32,
    /// Durata della misura in secondi.
    #[arg(long, default_value_t = 10)]
    seconds: u64,
    /// Dove mettere la finestra della webview.
    #[arg(long, value_enum, default_value_t = Placement::Visible)]
    placement: Placement,
    /// Lascia a WebKit il rilevamento dell'occlusione (per confronto).
    #[arg(long)]
    allow_throttling: bool,
    /// Non catturare l'audio.
    #[arg(long)]
    no_audio: bool,
    /// Salva un frame catturato (formato PPM) a metà misura.
    #[arg(long)]
    snapshot: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Placement {
    /// Finestra visibile sullo schermo.
    Visible,
    /// Finestra spostata fuori dallo schermo.
    Offscreen,
    /// Finestra sotto tutte le altre.
    Behind,
    /// Finestra coperta da un'altra finestra opaca (simula l'operatore che lavora sopra).
    Covered,
    /// Finestra quasi trasparente (opacità 1%).
    Transparent,
}

enum UserEvent {
    Exit(i32),
    /// Chiede al thread principale i pid dei processi ausiliari della webview.
    HelperPids(std::sync::mpsc::Sender<Vec<u32>>),
}

/// Raccoglie statistiche e, su richiesta, copia un frame.
struct Sink {
    stats: Mutex<CaptureStats>,
    want_snapshot: AtomicBool,
    snapshot: Mutex<Option<(u32, u32, Vec<u8>)>>,
}

impl FrameSink for Sink {
    fn on_video(&self, frame: &VideoFrame<'_>) {
        self.stats.lock().unwrap().on_frame(Instant::now());
        if self.want_snapshot.swap(false, Ordering::Relaxed) {
            let mut rgb = Vec::with_capacity((frame.width * frame.height * 3) as usize);
            for row in frame.data.chunks(frame.stride).take(frame.height as usize) {
                for px in row[..frame.width as usize * 4].chunks_exact(4) {
                    rgb.extend_from_slice(&[px[2], px[1], px[0]]); // BGRA → RGB
                }
            }
            *self.snapshot.lock().unwrap() = Some((frame.width, frame.height, rgb));
        }
    }

    fn on_audio(&self, samples: &[f32], _channels: u32, _rate: u32) {
        self.stats.lock().unwrap().on_audio(samples);
    }
}

fn main() -> anyhow::Result<()> {
    playout_core::logging::init();
    let args = Args::parse();

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let title = format!("Playout web output {}", std::process::id());

    let mut builder = WindowBuilder::new()
        .with_title(&title)
        .with_decorations(false)
        .with_resizable(false)
        .with_inner_size(PhysicalSize::new(args.width, args.height));
    match args.placement {
        Placement::Visible => {}
        Placement::Offscreen => builder = builder.with_position(PhysicalPosition::new(-30_000, 0)),
        Placement::Behind => builder = builder.with_always_on_bottom(true),
        Placement::Covered | Placement::Transparent => {}
    }
    let window = builder.build(&event_loop)?;
    // La dimensione è in pixel: la ribadiamo dopo che la finestra ha preso il suo schermo.
    window.set_inner_size(PhysicalSize::new(args.width, args.height));
    let _cover = if args.placement == Placement::Covered {
        let cover = WindowBuilder::new()
            .with_title("Copertura")
            .with_decorations(false)
            .with_always_on_top(true)
            .with_inner_size(window.outer_size())
            .with_position(window.outer_position().unwrap_or_default())
            .build(&event_loop)?;
        Some(cover)
    } else {
        None
    };
    println!(
        "Finestra: {:?} px in posizione {:?} (scala {})",
        window.inner_size(),
        window.outer_position().ok(),
        window.scale_factor()
    );

    let webview = WebViewBuilder::new()
        .with_autoplay(true)
        .with_ipc_handler(|req| println!("  pagina: {}", req.body()));
    let webview = match &args.url {
        Some(url) => webview.with_url(url),
        None => webview.with_html(TEST_PAGE),
    };
    let webview = webview.build(&window)?;
    #[cfg(target_os = "macos")]
    if args.placement == Placement::Transparent {
        playout_web::set_window_alpha(&webview, 0.01);
    }
    #[cfg(target_os = "macos")]
    if !args.allow_throttling {
        let ok = playout_web::disable_occlusion_throttling(&webview);
        println!("Rilevamento occlusione WebKit disattivato: {ok}");
    }

    let target = capture_target(&window, &title);
    let config = CaptureConfig {
        width: args.width,
        height: args.height,
        fps: args.fps,
        audio: !args.no_audio,
    };
    let proxy = event_loop.create_proxy();
    let seconds = args.seconds;
    let snapshot = args.snapshot.clone();
    std::thread::spawn(move || {
        // Lascia alla pagina il tempo di caricarsi (e a WebKit di avviare i processi).
        std::thread::sleep(Duration::from_secs(2));
        let target = with_helper_pids(target, &proxy);
        let code = match measure(target, config, seconds, snapshot) {
            Ok(true) => 0,
            Ok(false) => 1,
            Err(e) => {
                eprintln!("Errore: {e:#}");
                2
            }
        };
        exit(&proxy, code);
    });

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(UserEvent::Exit(code)) => std::process::exit(code),
            Event::UserEvent(UserEvent::HelperPids(reply)) => {
                let _ = reply.send(helper_pids(&webview));
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}

fn exit(proxy: &EventLoopProxy<UserEvent>, code: i32) {
    if proxy.send_event(UserEvent::Exit(code)).is_err() {
        std::process::exit(code);
    }
}

#[cfg(target_os = "windows")]
fn capture_target(window: &Window, _title: &str) -> CaptureTarget {
    use tao::platform::windows::WindowExtWindows;
    CaptureTarget::RawHandle(window.hwnd())
}

#[cfg(not(target_os = "windows"))]
fn capture_target(_window: &Window, title: &str) -> CaptureTarget {
    CaptureTarget::TitledWindow {
        pid: std::process::id(),
        title: title.to_owned(),
        audio_pids: Vec::new(),
    }
}

#[cfg(target_os = "macos")]
fn helper_pids(webview: &wry::WebView) -> Vec<u32> {
    playout_web::webkit_helper_pids(webview)
}

#[cfg(not(target_os = "macos"))]
fn helper_pids(_webview: &wry::WebView) -> Vec<u32> {
    Vec::new()
}

fn with_helper_pids(target: CaptureTarget, proxy: &EventLoopProxy<UserEvent>) -> CaptureTarget {
    let CaptureTarget::TitledWindow { pid, title, .. } = target else {
        return target;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let pids = match proxy.send_event(UserEvent::HelperPids(tx)) {
        Ok(()) => rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    println!("Processi ausiliari WebKit: {pids:?}");
    CaptureTarget::TitledWindow {
        pid,
        title,
        audio_pids: pids,
    }
}

/// Cattura per `seconds` secondi e stampa le statistiche. `Ok(true)` se la prova passa.
fn measure(
    target: CaptureTarget,
    config: CaptureConfig,
    seconds: u64,
    snapshot: Option<PathBuf>,
) -> anyhow::Result<bool> {
    let sink = Arc::new(Sink {
        stats: Mutex::new(CaptureStats::default()),
        want_snapshot: AtomicBool::new(false),
        snapshot: Mutex::new(None),
    });
    let capture = Capture::start(&target, config, sink.clone())?;
    // Il primo secondo serve ad avviare lo stream: non lo misuriamo.
    std::thread::sleep(Duration::from_secs(1));
    let start = Instant::now();
    sink.stats.lock().unwrap().take(start);

    let mut per_second = Vec::new();
    for i in 1..=seconds {
        std::thread::sleep(
            (start + Duration::from_secs(i)).saturating_duration_since(Instant::now()),
        );
        if i == seconds / 2 && snapshot.is_some() {
            sink.want_snapshot.store(true, Ordering::Relaxed);
        }
        let s = sink.stats.lock().unwrap().take(Instant::now());
        println!("{i:>3}s  {}", line(&s));
        per_second.push(s);
    }
    capture.stop()?;

    if let (Some(path), Some((w, h, rgb))) = (snapshot, sink.snapshot.lock().unwrap().take()) {
        let mut f = BufWriter::new(File::create(&path)?);
        write!(f, "P6\n{w} {h}\n255\n")?;
        f.write_all(&rgb)?;
        println!("Frame salvato in {}", path.display());
    }

    Ok(verdict(&per_second, config))
}

fn line(s: &StatsSummary) -> String {
    let audio = match s.audio_rms_db {
        Some(db) => format!("audio {db:>6.1} dBFS"),
        None => "audio  nessuno".into(),
    };
    format!(
        "video {:>5.1} fps  buco max {:>4} ms  {audio}",
        s.fps,
        s.max_gap.as_millis()
    )
}

fn verdict(per_second: &[StatsSummary], config: CaptureConfig) -> bool {
    let n = per_second.len().max(1) as f64;
    let avg_fps = per_second.iter().map(|s| s.fps).sum::<f64>() / n;
    let worst_gap = per_second
        .iter()
        .map(|s| s.max_gap)
        .max()
        .unwrap_or_default();
    let audio_db = per_second
        .iter()
        .filter_map(|s| s.audio_rms_db)
        .fold(f32::MIN, f32::max);

    let video_ok =
        avg_fps >= f64::from(config.fps) * 0.95 && worst_gap < Duration::from_millis(100);
    let audio_ok = !config.audio || audio_db > -60.0;

    println!();
    println!(
        "Video: {avg_fps:.1} fps medi (obiettivo {}), buco peggiore {} ms → {}",
        config.fps,
        worst_gap.as_millis(),
        if video_ok { "OK" } else { "NON OK" }
    );
    if config.audio {
        println!(
            "Audio: livello massimo {} → {}",
            if audio_db > f32::MIN {
                format!("{audio_db:.1} dBFS")
            } else {
                "nessun audio".into()
            },
            if audio_ok { "OK" } else { "NON OK" }
        );
    }
    video_ok && audio_ok
}

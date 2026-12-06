//! `playout run`: uscita fullscreen su uno schermo, comandata da tastiera nel terminale.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use playout_core::config::OutputFormat;
use playout_engine::{Channel, EndAction, Event, OutputSink, Status};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tao::dpi::LogicalSize;
use tao::event::{Event as WinEvent, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopWindowTarget};
use tao::window::{Fullscreen, Window, WindowBuilder};

#[derive(clap::Args)]
pub struct RunArgs {
    /// Schermo di uscita (numero da `playout screens`); default lo schermo principale.
    #[arg(long)]
    screen: Option<usize>,
    /// Finestra normale invece del fullscreen (per le prove).
    #[arg(long)]
    windowed: bool,
    /// Formato di uscita, es. 1080p50 o 2160p50 (default dalla configurazione).
    #[arg(long, value_parser = crate::parse_format)]
    format: Option<OutputFormat>,
    /// Clip da preparare subito.
    file: Option<PathBuf>,
}

const HELP: &str = "\
Comandi:
  load <file> [black]   prepara una clip o un'immagine (black = nero alla fine)
  play                  manda in onda la clip pronta, o riprende dopo pausa/nero
  pause                 pausa (resta il frame)
  seek <s | m:ss>       salta a una posizione
  black                 nero subito (la clip resta in pausa)
  stop                  toglie la clip, nero
  status                stato del canale
  stats                 frame mostrati e scartati dall'uscita
  quit                  esce";

/// Elenca gli schermi collegati.
pub fn screens() {
    let event_loop = EventLoopBuilder::<()>::new().build();
    for (i, m) in event_loop.available_monitors().enumerate() {
        let size = m.size();
        println!(
            "{i}: {}  {}x{} px  scala {:.1}",
            m.name().unwrap_or_else(|| "senza nome".into()),
            size.width,
            size.height,
            m.scale_factor()
        );
    }
}

/// Manda in onda ogni file su un'uscita senza finestra e stampa le misure.
pub fn bench(format: OutputFormat, files: &[PathBuf]) -> Result<()> {
    let (ch, events) = Channel::new(format, OutputSink::Probe(Arc::new(|_: &[u8]| {})))?;
    ch.start()?;
    println!(
        "Uscita {}x{} @ {} fps",
        format.width, format.height, format.fps
    );
    for file in files {
        if let Err(e) = bench_one(&ch, &events, file) {
            println!("{:<24} ERRORE: {e:#}", file_name(file));
        }
        ch.stop();
    }
    Ok(())
}

fn bench_one(ch: &Channel, events: &std::sync::mpsc::Receiver<Event>, file: &Path) -> Result<()> {
    while events.try_recv().is_ok() {}
    ch.cue(file, EndAction::Hold)?;
    // `cue` manda l'evento Cued, con la durata, prima di tornare.
    let duration = events.try_iter().find_map(|e| match e {
        Event::Cued { duration, .. } => duration,
        _ => None,
    });
    let started = Instant::now();
    ch.take()?;
    let limit = duration.unwrap_or(Duration::from_secs(3)) + Duration::from_secs(10);
    let elapsed = loop {
        if duration.is_none() && started.elapsed() >= Duration::from_secs(3) {
            break started.elapsed();
        }
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(Event::Ended { .. }) => break started.elapsed(),
            Ok(Event::Error { message, .. }) => bail!("{message}"),
            _ if started.elapsed() > limit => bail!("non finisce entro {limit:?}"),
            _ => {}
        }
    };
    let p = ch.program_stats();
    let s = ch.sink_stats();
    println!(
        "{:<24} {:>6.1} fps clip   buco max {:>4} ms   tempo {:>5.2}s / {}   uscita scartati {}",
        file_name(file),
        p.frames as f64 / elapsed.as_secs_f64(),
        p.max_gap.as_millis(),
        elapsed.as_secs_f64(),
        duration.map_or("-".into(), |d| format!("{:.2}s", d.as_secs_f64())),
        s.dropped,
    );
    Ok(())
}

fn file_name(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

pub fn run(args: RunArgs, default_format: OutputFormat) -> Result<()> {
    // L'evento utente `()` chiede l'uscita dal loop.
    let event_loop = EventLoopBuilder::<()>::with_user_event().build();
    let window = build_window(&event_loop, &args)?;

    let format = args.format.unwrap_or(default_format);
    let (channel, events) = Channel::new(format, OutputSink::Window)?;
    // SAFETY: la finestra vive fino alla fine del loop, e il canale viene chiuso prima.
    unsafe { channel.set_window_handle(native_handle(&window)?)? };
    channel.start()?;

    println!(
        "Uscita {}x{} @ {} fps. Scrivi `help` per i comandi.",
        format.width, format.height, format.fps
    );

    std::thread::spawn(move || {
        for ev in events {
            print_event(&ev);
        }
    });

    let proxy = event_loop.create_proxy();
    let input = channel.clone();
    let first = args.file;
    std::thread::spawn(move || {
        // Il primo cue qui e non sul main thread: il preroll non deve bloccare la finestra.
        if let Some(file) = first
            && let Err(e) = input.cue(&file, EndAction::Hold)
        {
            eprintln!("! {e:#}");
        }
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            match execute(&input, line.trim()) {
                Ok(Flow::Continue) => {}
                Ok(Flow::Quit) => break,
                Err(e) => eprintln!("! {e:#}"),
            }
        }
        let _ = proxy.send_event(());
    });

    let mut channel = Some(channel);
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let quit = matches!(
            event,
            WinEvent::UserEvent(())
                | WinEvent::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                }
        );
        if quit {
            // Prima il canale (usa la finestra), poi la finestra.
            channel.take();
            let _ = &window;
            *flow = ControlFlow::Exit;
        }
    });
}

fn build_window(target: &EventLoopWindowTarget<()>, args: &RunArgs) -> Result<Window> {
    let monitor = match args.screen {
        Some(i) => Some(
            target
                .available_monitors()
                .nth(i)
                .with_context(|| format!("schermo {i} non trovato (vedi `playout screens`)"))?,
        ),
        None => target.primary_monitor(),
    };
    let builder = WindowBuilder::new()
        .with_title("Playout — program")
        .with_decorations(args.windowed);
    let builder = if args.windowed {
        builder.with_inner_size(LogicalSize::new(1280.0, 720.0))
    } else {
        builder.with_fullscreen(Some(Fullscreen::Borderless(monitor)))
    };
    let window = builder
        .build(target)
        .context("apertura della finestra di uscita")?;
    if !args.windowed {
        window.set_cursor_visible(false);
    }
    Ok(window)
}

fn native_handle(window: &Window) -> Result<usize> {
    let handle = window.window_handle().context("handle della finestra")?;
    Ok(match handle.as_raw() {
        RawWindowHandle::AppKit(h) => h.ns_view.as_ptr() as usize,
        RawWindowHandle::Win32(h) => h.hwnd.get() as usize,
        other => bail!("finestra non supportata: {other:?}"),
    })
}

enum Flow {
    Continue,
    Quit,
}

fn execute(ch: &Channel, line: &str) -> Result<Flow> {
    let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
    let rest = rest.trim();
    match cmd {
        "" => {}
        "load" => {
            let (path, action) = match rest.rsplit_once(' ') {
                Some((p, "black")) => (p.trim(), EndAction::Black),
                _ => (rest, EndAction::Hold),
            };
            if path.is_empty() {
                bail!("uso: load <file> [black]");
            }
            ch.cue(&PathBuf::from(unquote(path)), action)?;
        }
        "play" => {
            if ch.has_cued() {
                ch.take()?;
            } else {
                ch.resume()?;
            }
        }
        "pause" => ch.pause()?,
        "seek" => ch.seek(parse_time(rest)?)?,
        "black" => ch.black()?,
        "stop" => ch.stop(),
        "status" => print_status(&ch.status()),
        "stats" => {
            let s = ch.sink_stats();
            let p = ch.program_stats();
            println!(
                "uscita: mostrati {}  scartati {}   clip: {} frame, buco max {} ms",
                s.rendered,
                s.dropped,
                p.frames,
                p.max_gap.as_millis()
            );
        }
        "help" | "?" => println!("{HELP}"),
        "quit" | "exit" => return Ok(Flow::Quit),
        other => bail!("comando sconosciuto: {other} (scrivi `help`)"),
    }
    Ok(Flow::Continue)
}

/// Toglie le virgolette messe dal terminale quando si trascina un file.
fn unquote(s: &str) -> String {
    let s = s.trim_matches(|c| c == '\'' || c == '"');
    s.replace("\\ ", " ")
}

/// `90`, `1:30`, `1:30.5`, `1:02:03`.
fn parse_time(s: &str) -> Result<Duration> {
    let mut secs = 0.0f64;
    for part in s.split(':') {
        let v: f64 = part
            .parse()
            .with_context(|| format!("tempo non valido: {s:?}"))?;
        secs = secs * 60.0 + v;
    }
    if s.is_empty() || !secs.is_finite() || secs < 0.0 {
        bail!("tempo non valido: {s:?}");
    }
    Ok(Duration::from_secs_f64(secs))
}

fn fmt_time(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}.{}", s / 60, s % 60, d.subsec_millis() / 100)
}

fn print_status(s: &Status) {
    let name = |p: &Option<PathBuf>| p.as_deref().map_or("-".into(), file_name);
    let time = match (s.position, s.duration) {
        (Some(p), Some(d)) => format!("{} / {}", fmt_time(p), fmt_time(d)),
        (Some(p), None) => fmt_time(p),
        _ => "-".into(),
    };
    let state = match (s.black, s.paused) {
        (true, _) => "NERO",
        (false, true) => "pausa",
        (false, false) if s.on_air.is_some() => "in onda",
        _ => "-",
    };
    println!(
        "in onda: {}  [{state}]  {time}   pronta: {}",
        name(&s.on_air),
        name(&s.cued)
    );
}

fn print_event(ev: &Event) {
    match ev {
        Event::Cued { path, duration } => println!(
            "> pronta: {}{}",
            path.display(),
            duration.map_or(String::new(), |d| format!(" ({})", fmt_time(d)))
        ),
        Event::Taken { path } => println!("> in onda: {}", path.display()),
        Event::Ended { path, action } => println!(
            "> finita: {} ({})",
            path.display(),
            match action {
                EndAction::Hold => "hold",
                EndAction::Black => "nero",
            }
        ),
        Event::Error { path, message } => eprintln!("! errore su {}: {message}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempi() {
        assert_eq!(parse_time("90").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_time("1:30").unwrap(), Duration::from_secs(90));
        assert_eq!(parse_time("1:02:03").unwrap(), Duration::from_secs(3723));
        assert_eq!(parse_time("0:01.5").unwrap(), Duration::from_millis(1500));
        assert!(parse_time("").is_err());
        assert!(parse_time("a:10").is_err());
        assert!(parse_time("-3").is_err());
    }

    #[test]
    fn percorsi_trascinati() {
        assert_eq!(unquote("'/a b/c.mp4'"), "/a b/c.mp4");
        assert_eq!(unquote("/a\\ b/c.mp4"), "/a b/c.mp4");
    }
}

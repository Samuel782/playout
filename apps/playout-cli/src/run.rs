//! `playout run`: uscita fullscreen su uno schermo, comandata da tastiera nel terminale.

use std::hash::{DefaultHasher, Hasher};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use playout_core::Config;
use playout_core::config::OutputFormat;
use playout_core::section::Section;
use playout_engine::{
    AudioDevice, AudioLevels, Channel, ClipOptions, EndAction, Event, Ndi, OutputTarget, Status,
    VideoProbe, VideoWindow, WebHost,
};
use playout_media::pdf::{self, PdfDeck};
use tao::dpi::LogicalSize;
use tao::event::{Event as WinEvent, WindowEvent};

use crate::web::{self, Ui, WebSlot};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopWindowTarget};
use tao::window::{Fullscreen, Window, WindowBuilder};

#[derive(clap::Args)]
pub struct RunArgs {
    #[command(flatten)]
    window: WindowArgs,
    /// Formato di uscita, es. 1080p50 o 2160p50 (default dalla configurazione).
    #[arg(long)]
    format: Option<OutputFormat>,
    #[command(flatten)]
    outputs: OutputArgs,
    /// Clip da preparare subito.
    file: Option<PathBuf>,
}

/// Finestra di uscita.
#[derive(clap::Args)]
pub struct WindowArgs {
    /// Schermo di uscita (numero da `playout screens`); default lo schermo principale.
    #[arg(long)]
    screen: Option<usize>,
    /// Finestra normale invece del fullscreen (per le prove).
    #[arg(long)]
    windowed: bool,
    /// Nessuna finestra: solo le altre uscite (NDI, scheda audio).
    #[arg(long, conflicts_with = "windowed")]
    no_window: bool,
}

/// Uscite NDI e audio: i flag vincono sulla configurazione.
#[derive(clap::Args)]
pub struct OutputArgs {
    /// Uscita NDI; `--ndi=NOME` per il nome (default dalla configurazione, o "Playout").
    #[arg(long, num_args = 0..=1, require_equals = true, value_name = "NOME")]
    ndi: Option<Option<String>>,
    /// Scheda audio (nome, parte del nome o id da `playout audio-devices`).
    #[arg(long, value_name = "SCHEDA")]
    audio_device: Option<String>,
    /// Canali della scheda per sinistro e destro, es. 3,4.
    #[arg(long, value_name = "L,R", value_parser = parse_channels)]
    audio_channels: Option<(u32, u32)>,
    /// Ritardo della scheda audio in ms (negativo = anticipo), per allinearla a OBS.
    #[arg(long, value_name = "MS", allow_negative_numbers = true)]
    audio_offset: Option<i64>,
    /// Nessuna uscita su scheda audio.
    #[arg(long, conflicts_with_all = ["audio_device", "audio_channels", "audio_offset"])]
    no_audio: bool,
}

impl OutputArgs {
    /// Uscite NDI e audio. `audio_default`: la scheda audio c'è anche senza flag, se la
    /// configurazione la abilita.
    fn targets(&self, config: &Config, audio_default: bool) -> Vec<Box<dyn OutputTarget>> {
        let mut targets: Vec<Box<dyn OutputTarget>> = Vec::new();
        let ndi = match &self.ndi {
            Some(name) => Some(name.clone().unwrap_or_else(|| config.ndi.name.clone())),
            None => config.ndi.enabled.then(|| config.ndi.name.clone()),
        };
        if let Some(name) = ndi {
            targets.push(Box::new(Ndi { name }));
        }
        let asked = self.audio_device.is_some()
            || self.audio_channels.is_some()
            || self.audio_offset.is_some();
        if !self.no_audio && (asked || (audio_default && config.audio.enabled)) {
            let a = &config.audio;
            let device = self
                .audio_device
                .clone()
                .or_else(|| (!a.device.is_empty()).then(|| a.device.clone()));
            let channels = self
                .audio_channels
                .or_else(|| (a.channels != [1, 2]).then_some((a.channels[0], a.channels[1])));
            targets.push(Box::new(AudioDevice {
                device,
                channels,
                offset_ms: self.audio_offset.unwrap_or(a.offset_ms),
            }));
        }
        targets
    }
}

/// `3,4` → (3, 4).
fn parse_channels(s: &str) -> Result<(u32, u32)> {
    let (l, r) = s.split_once(',').context("atteso L,R, es. 3,4")?;
    let (l, r): (u32, u32) = (l.trim().parse()?, r.trim().parse()?);
    if l == 0 || r == 0 {
        bail!("i canali partono da 1");
    }
    Ok((l, r))
}

const HELP: &str = "\
Comandi:
  load <file> [black] [vol=0.8]
                        prepara una clip, un'immagine o un PDF (black = nero alla fine)
  load <https://…> [sel=<css> | rect=x,y,l,a]
                        prepara una pagina web, o solo una sua parte: un elemento
                        (selettore CSS) o un rettangolo (solo Mac; serve il permesso
                        Registrazione schermo)
  next | prev           slide avanti / indietro
  page <n>              salta a una slide
  play                  manda in onda la clip pronta, o riprende dopo pausa/nero
  pause                 pausa (resta il frame)
  seek <s | m:ss>       salta a una posizione
  black                 nero subito (la clip resta in pausa)
  stop                  toglie la clip, nero
  vol <v>               volume della clip in onda (1 = invariato)
  master <v>            volume generale
  vu                    accende/spegne i livelli audio
  status                stato del canale
  stats                 buffer mostrati e scartati da ogni uscita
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

/// Elenca le schede audio di uscita.
pub fn audio_devices() -> Result<()> {
    for d in playout_engine::audio_devices()? {
        println!(
            "{}{}  ({} canali){}",
            d.name,
            d.id.map_or(String::new(), |id| format!("  id {id}")),
            d.channels,
            if d.is_default { "  [default]" } else { "" }
        );
    }
    Ok(())
}

/// Manda in onda ogni file senza finestra (più NDI o scheda audio, se chiesti) e stampa
/// le misure.
pub fn bench(
    format: OutputFormat,
    outputs: &OutputArgs,
    config: &Config,
    files: &[PathBuf],
) -> Result<()> {
    // Impronta dell'ultimo frame in uscita: per cronometrare i cambi di slide.
    let frame = Arc::new(AtomicU64::new(0));
    let seen = frame.clone();
    let watching = Arc::new(AtomicBool::new(false));
    let watch = watching.clone();
    let mut targets: Vec<Box<dyn OutputTarget>> =
        vec![Box::new(VideoProbe(Arc::new(move |data: &[u8]| {
            // Solo con le slide: con i video non serve e pesa.
            if !watch.load(Ordering::Relaxed) {
                return;
            }
            let mut h = DefaultHasher::new();
            data.iter().step_by(101).for_each(|b| h.write_u8(*b));
            seen.store(h.finish(), Ordering::Relaxed);
        })))];
    targets.extend(outputs.targets(config, false));
    let labels: Vec<String> = targets.iter().map(|t| t.label()).collect();
    let (ch, events) = Channel::new(format, targets)?;
    ch.start()?;
    println!("Uscita {format} → {}", labels.join(", "));
    for file in files {
        let deck = pdf::is_pdf(file);
        watching.store(deck, Ordering::Relaxed);
        let result = if deck {
            bench_slides(&ch, &frame, file)
        } else {
            bench_one(&ch, &events, file)
        };
        if let Err(e) = result {
            println!("{:<24} ERRORE: {e:#}", file_name(file));
        }
        ch.stop();
    }
    Ok(())
}

/// Sfoglia un deck e misura quanto passa dal comando al frame nuovo in uscita.
fn bench_slides(ch: &Channel, frame: &AtomicU64, file: &Path) -> Result<()> {
    let opened = Instant::now();
    cue(ch, file, ClipOptions::default())?;
    let open_ms = opened.elapsed().as_millis();
    ch.take()?;
    std::thread::sleep(Duration::from_secs(1));
    let (_, pages) = ch.status().slide.context("non sono slide")?;

    println!(
        "{:<24} {pages} pagine, prima pagina pronta in {open_ms} ms",
        file_name(file)
    );
    // Fa `count` cambi e stampa i tempi. `pace`: il tempo fra un comando e l'altro, in cui
    // si preparano le pagine vicine.
    let measure = |name: &str, count: usize, pace: u64, go: &dyn Fn(usize) -> Result<()>| {
        let mut done = Vec::new();
        for i in 0..count {
            std::thread::sleep(Duration::from_millis(pace));
            let before = frame.load(Ordering::Relaxed);
            let start = Instant::now();
            go(i)?;
            while start.elapsed() <= Duration::from_secs(3) {
                if frame.load(Ordering::Relaxed) != before {
                    done.push(start.elapsed().as_millis());
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        println!(
            "  {name:<8} {count:>3} cambi   media {:>4} ms   max {:>4} ms   senza cambio {}",
            done.iter().sum::<u128>() / done.len().max(1) as u128,
            done.iter().max().copied().unwrap_or(0),
            count - done.len(),
        );
        anyhow::Ok(())
    };
    measure("avanti", pages.saturating_sub(1), 400, &|_| ch.turn(1))?;
    measure("indietro", pages.min(20).saturating_sub(1), 400, &|_| {
        ch.turn(-1)
    })?;
    // Chi preme in fretta arriva mentre si disegna ancora la pagina vicina.
    ch.page(0)?;
    measure("veloci", pages.min(30).saturating_sub(1), 100, &|_| {
        ch.turn(1)
    })?;
    if pages > 10 {
        // Salti lontani, fuori dalle pagine già pronte.
        measure("salti", 20, 400, &|i| {
            ch.page((i * (pages / 2 + 1) + 3) % pages)
        })?;
    }
    println!("  uscite scartati {}", dropped(ch));
    Ok(())
}

fn dropped(ch: &Channel) -> u64 {
    ch.sink_stats().iter().map(|(_, s)| s.dropped).sum()
}

/// Prepara un file: i PDF come slide, il resto come clip.
fn cue(ch: &Channel, file: &Path, options: ClipOptions) -> Result<()> {
    if pdf::is_pdf(file) {
        ch.cue_deck(file, Box::new(PdfDeck::open(file)?))
    } else {
        ch.cue(file, options)
    }
}

/// `https://…`, con in coda `sel=<selettore css>` o `rect=x,y,larghezza,altezza` per
/// mostrare solo una parte della pagina. Il selettore va fino a fine riga (può avere spazi).
fn parse_web(what: &str) -> Result<(&str, Option<Section>)> {
    let what = what.trim();
    let Some((url, rest)) = what.split_once(char::is_whitespace) else {
        return Ok((what, None));
    };
    let rest = rest.trim();
    let section = if let Some(selector) = rest.strip_prefix("sel=") {
        Section::Element {
            selector: selector.trim().to_owned(),
        }
    } else if let Some(r) = rest.strip_prefix("rect=") {
        let n: Vec<f64> = r
            .split(',')
            .map(|v| v.trim().parse::<f64>())
            .collect::<Result<_, _>>()
            .context("uso: rect=x,y,larghezza,altezza")?;
        let [x, y, w, h] = n[..] else {
            bail!("uso: rect=x,y,larghezza,altezza");
        };
        Section::Rect { x, y, w, h }
    } else {
        bail!("dopo l'indirizzo: sel=<selettore css> oppure rect=x,y,larghezza,altezza");
    };
    section.check()?;
    Ok((url, Some(section)))
}

/// Prepara un indirizzo web o un file.
fn cue_any(ch: &Channel, web: &dyn WebHost, what: &str, options: ClipOptions) -> Result<()> {
    if playout_media::is_web_url(what) {
        let (url, section) = parse_web(what)?;
        let source = web.source(url, section)?;
        ch.install(ch.prepare_live(Path::new(url), source)?);
        Ok(())
    } else {
        cue(ch, Path::new(what), options)
    }
}

fn bench_one(ch: &Channel, events: &Receiver<Event>, file: &Path) -> Result<()> {
    while events.try_recv().is_ok() {}
    cue(ch, file, EndAction::Hold.into())?;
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
    println!(
        "{:<24} {:>6.1} fps clip   buco max {:>4} ms   tempo {:>5.2}s / {}   uscite scartati {}",
        file_name(file),
        p.frames as f64 / elapsed.as_secs_f64(),
        p.max_gap.as_millis(),
        elapsed.as_secs_f64(),
        duration.map_or("-".into(), |d| format!("{:.2}s", d.as_secs_f64())),
        dropped(ch),
    );
    Ok(())
}

fn file_name(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Uscita aperta: canale avviato, con la sua finestra (se c'è) e il loop degli eventi.
pub struct Program {
    pub event_loop: EventLoop<Ui>,
    format: OutputFormat,
    window: Option<Window>,
    pub channel: Channel,
    /// Nomi delle uscite, es. "finestra, NDI Playout".
    pub labels: String,
}

/// Apre la finestra (se chiesta) e le uscite, più `extra`, e avvia il canale in nero.
/// Restituisce anche gli eventi del canale.
pub fn open(
    window: &WindowArgs,
    outputs: &OutputArgs,
    format: OutputFormat,
    config: &Config,
    extra: Vec<Box<dyn OutputTarget>>,
) -> Result<(Program, Receiver<Event>)> {
    let event_loop = EventLoopBuilder::<Ui>::with_user_event().build();
    let win = if window.no_window {
        None
    } else {
        Some(build_window(&event_loop, window)?)
    };
    let mut targets: Vec<Box<dyn OutputTarget>> = Vec::new();
    if win.is_some() {
        targets.push(Box::new(VideoWindow));
    }
    targets.extend(outputs.targets(config, true));
    targets.extend(extra);
    if targets.is_empty() {
        bail!("nessuna uscita: togli --no-window o aggiungi --ndi / --audio-device");
    }
    let labels: Vec<String> = targets.iter().map(|t| t.label()).collect();
    let (channel, events) = Channel::new(format, targets)?;
    if let Some(w) = &win {
        // SAFETY: la finestra vive fino alla fine del loop, e il canale viene chiuso prima.
        unsafe { channel.set_window_handle(playout_engine::native_handle(w)?)? };
    }
    channel.start()?;
    let program = Program {
        event_loop,
        format,
        window: win,
        channel,
        labels: labels.join(", "),
    };
    Ok((program, events))
}

impl Program {
    /// Per aprire pagine web dal motore: la finestra sta nel loop di questo programma.
    pub fn web_host(&self) -> Arc<dyn WebHost> {
        web::Host::new(self.event_loop.create_proxy(), self.format)
    }

    /// Gira il loop della finestra finché arriva `Ui::Quit` o si chiude la finestra
    /// d'uscita. `before_exit` si chiama prima di chiudere il canale.
    pub fn run_loop(self, mut before_exit: impl FnMut() + 'static) -> ! {
        let Self {
            event_loop,
            format,
            window,
            channel,
            ..
        } = self;
        let mut channel = Some(channel);
        let mut web_slot: Option<WebSlot> = None;
        let proxy = event_loop.create_proxy();
        let output_window = window.as_ref().map(Window::id);
        event_loop.run(move |event, target, flow| {
            *flow = ControlFlow::Wait;
            let quit = match event {
                WinEvent::UserEvent(Ui::Quit) => true,
                // La finestra della pagina web non è l'uscita: chiuderla non esce.
                WinEvent::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    window_id,
                    ..
                } => output_window == Some(window_id),
                WinEvent::UserEvent(open @ Ui::OpenWeb { .. }) => {
                    let size = (format.width, format.height);
                    web::open_web(target, &proxy, &mut web_slot, size, open);
                    false
                }
                WinEvent::UserEvent(Ui::WebLoaded(id)) => {
                    web::web_loaded(&mut web_slot, id);
                    false
                }
                WinEvent::UserEvent(Ui::CloseWeb(id)) => {
                    web::close_web(&mut web_slot, id);
                    false
                }
                _ => false,
            };
            if quit && channel.is_some() {
                before_exit();
                // Prima il canale (usa la finestra), poi la finestra.
                channel.take();
                web_slot.take();
                let _ = &window;
                *flow = ControlFlow::Exit;
            }
        })
    }
}

pub fn run(args: RunArgs, config: &Config) -> Result<()> {
    let format = args.format.unwrap_or(config.output);
    let (program, events) = open(&args.window, &args.outputs, format, config, Vec::new())?;
    println!(
        "Uscita {format} → {}. Scrivi `help` per i comandi.",
        program.labels
    );

    let vu = Arc::new(AtomicBool::new(false));
    let show_vu = vu.clone();
    std::thread::spawn(move || {
        for ev in events {
            match ev {
                Event::Levels(l) if show_vu.load(Ordering::Relaxed) => print_levels(&l),
                Event::Levels(_) => {}
                ev => print_event(&ev),
            }
        }
    });

    let proxy = program.event_loop.create_proxy();
    let input = program.channel.clone();
    let web = program.web_host();
    let first = args.file;
    std::thread::spawn(move || {
        // Il primo cue qui e non sul main thread: il preroll non deve bloccare la finestra.
        if let Some(file) = first
            && let Err(e) = cue_any(
                &input,
                web.as_ref(),
                &file.to_string_lossy(),
                EndAction::Hold.into(),
            )
        {
            eprintln!("! {e:#}");
        }
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            match execute(&input, web.as_ref(), &vu, line.trim()) {
                Ok(Flow::Continue) => {}
                Ok(Flow::Quit) => break,
                Err(e) => eprintln!("! {e:#}"),
            }
        }
        let _ = proxy.send_event(Ui::Quit);
    });

    program.run_loop(|| {})
}

fn build_window(target: &EventLoopWindowTarget<Ui>, args: &WindowArgs) -> Result<Window> {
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

enum Flow {
    Continue,
    Quit,
}

fn execute(ch: &Channel, web: &dyn WebHost, vu: &AtomicBool, line: &str) -> Result<Flow> {
    let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
    let rest = rest.trim();
    match cmd {
        "" => {}
        "load" => {
            let (path, options) = parse_load(rest)?;
            cue_any(ch, web, &unquote(path), options)?;
        }
        "vol" => ch.set_volume(parse_volume(rest)?)?,
        "master" => ch.set_master_volume(parse_volume(rest)?),
        "vu" => {
            let on = !vu.fetch_xor(true, Ordering::Relaxed);
            println!("livelli audio {}", if on { "accesi" } else { "spenti" });
        }
        "play" => {
            if ch.has_cued() {
                ch.take()?;
            } else {
                ch.resume()?;
            }
        }
        "pause" => ch.pause()?,
        "next" => ch.turn(1)?,
        "prev" => ch.turn(-1)?,
        "page" => {
            let n: usize = rest.parse().context("uso: page <n>")?;
            ch.page(n.checked_sub(1).context("le pagine partono da 1")?)?;
        }
        "seek" => ch.seek(parse_time(rest)?)?,
        "black" => ch.black()?,
        "stop" => ch.stop(),
        "status" => print_status(&ch.status()),
        "stats" => {
            for (name, s) in ch.sink_stats() {
                println!("{name}: mostrati {}  scartati {}", s.rendered, s.dropped);
            }
            let p = ch.program_stats();
            println!(
                "clip: {} frame, buco max {} ms",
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

/// `file.mp4 [black] [vol=0.8]`: le opzioni stanno in fondo, in qualsiasi ordine.
fn parse_load(rest: &str) -> Result<(&str, ClipOptions)> {
    let mut options = ClipOptions::default();
    let mut path = rest;
    while let Some((head, last)) = path.rsplit_once(' ') {
        if last == "black" {
            options.end_action = EndAction::Black;
        } else if let Some(v) = last.strip_prefix("vol=") {
            options.volume = parse_volume(v)?;
        } else {
            break;
        }
        path = head.trim_end();
    }
    if path.is_empty() {
        bail!("uso: load <file> [black] [vol=0.8]");
    }
    Ok((path, options))
}

pub(crate) fn parse_volume(s: &str) -> Result<f64> {
    let v: f64 = s
        .trim()
        .parse()
        .with_context(|| format!("volume non valido: {s:?}"))?;
    if !(0.0..=4.0).contains(&v) {
        bail!("volume fra 0 e 4");
    }
    Ok(v)
}

/// Barra per canale: da -60 a 0 dBFS, picco con `|`.
fn print_levels(l: &AudioLevels) {
    const WIDTH: usize = 30;
    let pos = |db: f64| (((db + 60.0) / 60.0).clamp(0.0, 1.0) * WIDTH as f64) as usize;
    let bars: Vec<String> = l
        .rms
        .iter()
        .zip(&l.peak)
        .map(|(&rms, &peak)| {
            let mut bar: Vec<char> = (0..WIDTH)
                .map(|i| if i < pos(rms) { '#' } else { ' ' })
                .collect();
            if let Some(c) = bar.get_mut(pos(peak).min(WIDTH - 1)) {
                *c = '|';
            }
            format!("[{}] {:>5.1}", bar.into_iter().collect::<String>(), rms)
        })
        .collect();
    println!("vu {}", bars.join("  "));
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

pub(crate) fn fmt_time(d: Duration) -> String {
    let s = d.as_secs();
    format!("{}:{:02}.{}", s / 60, s % 60, d.subsec_millis() / 100)
}

fn print_status(s: &Status) {
    let name = |p: &Option<PathBuf>| p.as_deref().map_or("-".into(), file_name);
    let time = match (s.position, s.duration) {
        _ if let Some((page, pages)) = s.slide => format!("slide {} di {pages}", page + 1),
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
        Event::PageError {
            path,
            page,
            message,
        } => eprintln!("! {} pagina {}: {message}", path.display(), page + 1),
        Event::Levels(l) => print_levels(l),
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
    fn ndi_non_mangia_il_file() {
        use clap::Parser;
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            run: RunArgs,
        }
        let c = Cli::try_parse_from(["x", "--ndi", "clip.mp4"]).unwrap();
        assert_eq!(c.run.outputs.ndi, Some(None));
        assert_eq!(c.run.file, Some(PathBuf::from("clip.mp4")));
        let c = Cli::try_parse_from(["x", "--ndi=Sala A"]).unwrap();
        assert_eq!(c.run.outputs.ndi, Some(Some("Sala A".into())));
    }

    #[test]
    fn opzioni_di_load() {
        let (p, o) = parse_load("/a b/c.mp4 black vol=0.5").unwrap();
        assert_eq!(p, "/a b/c.mp4");
        assert_eq!(o.end_action, EndAction::Black);
        assert_eq!(o.volume, 0.5);
        let (p, o) = parse_load("c.mp4").unwrap();
        assert_eq!((p, o), ("c.mp4", ClipOptions::default()));
        assert!(parse_load("c.mp4 vol=9").is_err());
        assert_eq!(parse_channels("3,4").unwrap(), (3, 4));
        assert!(parse_channels("0,1").is_err());
    }

    #[test]
    fn indirizzi_con_sezione() {
        assert_eq!(
            parse_web("https://a.it/x").unwrap(),
            ("https://a.it/x", None)
        );
        let (u, s) = parse_web("https://a.it/x sel=#grafico .barre").unwrap();
        assert_eq!(u, "https://a.it/x");
        assert_eq!(
            s,
            Some(Section::Element {
                selector: "#grafico .barre".into()
            })
        );
        let (_, s) = parse_web("https://a.it rect=0, 100,800,450").unwrap();
        assert_eq!(
            s,
            Some(Section::Rect {
                x: 0.0,
                y: 100.0,
                w: 800.0,
                h: 450.0
            })
        );
        assert!(parse_web("https://a.it rect=1,2,3").is_err());
        assert!(parse_web("https://a.it rect=0,0,0,5").is_err());
        assert!(parse_web("https://a.it sel=").is_err());
        assert!(parse_web("https://a.it altro").is_err());
    }

    #[test]
    fn percorsi_trascinati() {
        assert_eq!(unquote("'/a b/c.mp4'"), "/a b/c.mp4");
        assert_eq!(unquote("/a\\ b/c.mp4"), "/a b/c.mp4");
    }
}

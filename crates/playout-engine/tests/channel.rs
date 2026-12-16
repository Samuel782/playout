//! Prova del canale senza finestra: l'uscita va in probe che leggono la luma dei pixel e il
//! livello dell'audio.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use playout_core::config::OutputFormat;
use playout_engine::{
    AudioProbe, Channel, ClipOptions, EndAction, Event, LiveFeed, LiveSource, OutputTarget, Slides,
    VideoProbe,
};

const W: u32 = 320;
const H: u32 = 180;
const NERO: u8 = 16;

/// Luma al centro e sul bordo sinistro dell'ultimo frame in uscita, livello dell'ultimo
/// blocco audio.
#[derive(Default)]
struct Pixels {
    center: AtomicU8,
    left: AtomicU8,
    /// Valore RMS (lineare, bit di un f32).
    rms: AtomicU32,
}

impl Pixels {
    fn center(&self) -> u8 {
        self.center.load(Ordering::Relaxed)
    }

    fn rms(&self) -> f32 {
        f32::from_bits(self.rms.load(Ordering::Relaxed))
    }
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
}

const FORMAT: OutputFormat = OutputFormat {
    width: W,
    height: H,
    fps: 25,
};

fn probes(px: &Arc<Pixels>) -> Vec<Box<dyn OutputTarget>> {
    let video = px.clone();
    let audio = px.clone();
    vec![
        Box::new(VideoProbe(Arc::new(move |data: &[u8]| {
            let row = (H / 2 * W) as usize;
            video
                .center
                .store(data[row + W as usize / 2], Ordering::Relaxed);
            video.left.store(data[row + 5], Ordering::Relaxed);
        }))),
        Box::new(AudioProbe(Arc::new(move |samples: &[f32]| {
            audio.rms.store(rms(samples).to_bits(), Ordering::Relaxed);
        }))),
    ]
}

/// Un test alla volta: misurano tempi reali, e sui runner di CI (pochi core) più pipeline
/// insieme ritardano il primo frame di oltre 100 ms.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn channel() -> (Channel, Receiver<Event>, Arc<Pixels>) {
    let px = Arc::new(Pixels::default());
    let (ch, rx) = Channel::new(FORMAT, probes(&px)).expect("canale");
    ch.start().expect("avvio");
    (ch, rx, px)
}

/// Clip e immagine di prova, generate una volta per tutti i test (che girano in parallelo).
struct Media {
    clip: PathBuf,
    image: PathBuf,
    beat: PathBuf,
}

fn media() -> &'static Media {
    static MEDIA: OnceLock<Media> = OnceLock::new();
    MEDIA.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("playout-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Media {
            clip: white_clip(&dir),
            image: red_square(&dir),
            beat: beat_clip(&dir),
        }
    })
}

fn render(description: &str, out: &Path) {
    render_files(description, &[], out);
}

/// Come `render`, con dei `filesrc` (nome, file) nella pipeline.
fn render_files(description: &str, sources: &[(&str, &Path)], out: &Path) {
    playout_engine::init().unwrap();
    // Il percorso va come proprietà: nel testo della pipeline le `\` di Windows sono escape.
    let p = gst::parse::launch(&format!("{description} ! filesink name=out"))
        .unwrap()
        .downcast::<gst::Bin>()
        .unwrap();
    p.by_name("out").unwrap().set_property("location", out);
    for (name, path) in sources {
        p.by_name(name).unwrap().set_property("location", *path);
    }
    p.set_state(gst::State::Playing).unwrap();
    let bus = p.bus().unwrap();
    let msg = bus
        .timed_pop_filtered(
            gst::ClockTime::from_seconds(20),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        )
        .expect("timeout generando il media");
    assert!(matches!(msg.view(), gst::MessageView::Eos(_)), "{msg:?}");
    p.set_state(gst::State::Null).unwrap();
}

/// Clip bianca 16:9 di un secondo, con un tono a 440 Hz (RMS ~0,35).
fn white_clip(dir: &Path) -> PathBuf {
    let out = dir.join("bianco.avi");
    render(
        "audiotestsrc num-buffers=25 samplesperbuffer=1920 wave=sine volume=0.5 \
         ! audio/x-raw,format=S16LE,rate=48000,channels=2 ! mux. \
         videotestsrc num-buffers=25 pattern=white \
         ! video/x-raw,width=640,height=360,framerate=25/1 ! jpegenc ! avimux name=mux",
        &out,
    );
    out
}

/// Clip di 3 s con un lampo bianco e un bip a 440 Hz ogni mezzo secondo, insieme (200 ms
/// l'uno, 6 volte). Frame e campioni si scrivono qui, senza generatori che sbagliano il
/// tempo.
fn beat_clip(dir: &Path) -> PathBuf {
    const FPS: usize = 25;
    const SECONDS: usize = 3;
    let frame_ms = |f: usize| f * 1000 / FPS;
    let video: Vec<u8> = (0..FPS * SECONDS)
        .flat_map(|f| vec![if frame_ms(f) % 500 < 200 { 235 } else { 16 }; 640 * 360])
        .collect();
    let mut wav = Vec::new();
    let samples = 48_000 * SECONDS;
    for header in [
        b"RIFF".as_slice(),
        &(36 + samples as u32 * 4).to_le_bytes(),
        b"WAVEfmt ",
        &16u32.to_le_bytes(),
        &1u16.to_le_bytes(), // PCM
        &2u16.to_le_bytes(), // stereo
        &48_000u32.to_le_bytes(),
        &(48_000u32 * 4).to_le_bytes(),
        &4u16.to_le_bytes(),
        &16u16.to_le_bytes(),
        b"data",
        &(samples as u32 * 4).to_le_bytes(),
    ] {
        wav.extend_from_slice(header);
    }
    for n in 0..samples {
        let on = n / 48 % 500 < 200;
        let x = if on {
            (16_000.0 * (std::f32::consts::TAU * 440.0 * n as f32 / 48_000.0).sin()) as i16
        } else {
            0
        };
        wav.extend_from_slice(&x.to_le_bytes());
        wav.extend_from_slice(&x.to_le_bytes());
    }
    let (gray, pcm, out) = (
        dir.join("beat.gray"),
        dir.join("beat.wav"),
        dir.join("beat.avi"),
    );
    std::fs::write(&gray, video).unwrap();
    std::fs::write(&pcm, wav).unwrap();
    render_files(
        "filesrc name=audio ! wavparse ! audioconvert ! mux. \
         filesrc name=video ! rawvideoparse format=gray8 width=640 height=360 framerate=25/1 \
         ! videoconvert ! jpegenc ! avimux name=mux",
        &[("audio", &pcm), ("video", &gray)],
        &out,
    );
    out
}

/// Immagine rossa quadrata: in uscita 16:9 deve avere le bande nere ai lati.
fn red_square(dir: &Path) -> PathBuf {
    let out = dir.join("rosso.png");
    render(
        "videotestsrc num-buffers=1 pattern=red ! video/x-raw,width=400,height=400 ! pngenc",
        &out,
    );
    out
}

fn wait_for(rx: &Receiver<Event>, what: impl Fn(&Event) -> bool) -> Event {
    loop {
        let ev = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("evento non arrivato");
        if what(&ev) {
            return ev;
        }
    }
}

fn settle() {
    std::thread::sleep(Duration::from_millis(400));
}

/// Aspetta che `cond` diventi vera (al massimo 4 s): su un runner lento un take può
/// metterci più dei 400 ms di `settle`. Per le cose che devono *comparire*; per quelle che
/// devono *non* esserci si aspetta con `settle` e poi si guarda.
fn eventually(what: &str, cond: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(4);
    while !cond() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn cue_take_hold_nero() {
    let _one = serial();
    let Media { clip, image, .. } = media();
    let (ch, rx, px) = channel();

    settle();
    assert_eq!(
        px.center.load(Ordering::Relaxed),
        NERO,
        "all'avvio l'uscita è nera"
    );

    // Clip con hold: dopo la fine resta l'ultimo frame bianco.
    ch.cue(clip, EndAction::Hold).unwrap();
    wait_for(&rx, |e| matches!(e, Event::Cued { .. }));
    settle();
    assert_eq!(
        px.center.load(Ordering::Relaxed),
        NERO,
        "il cue non va in onda"
    );
    ch.take().unwrap();
    wait_for(&rx, |e| matches!(e, Event::Ended { .. }));
    settle();
    assert!(
        px.center.load(Ordering::Relaxed) > 200,
        "hold sull'ultimo frame"
    );

    // Immagine: taglio, letterbox con bande nere.
    ch.cue(image, EndAction::Hold).unwrap();
    ch.take().unwrap();
    settle();
    let center = px.center.load(Ordering::Relaxed);
    assert!((70..95).contains(&center), "rosso al centro, luma {center}");
    assert_eq!(
        px.left.load(Ordering::Relaxed),
        NERO,
        "banda nera a sinistra"
    );
    assert!(ch.status().duration.is_none(), "un'immagine non ha durata");

    // Stop: nero.
    ch.stop();
    settle();
    assert_eq!(px.center.load(Ordering::Relaxed), NERO);

    // Clip con fine in nero.
    ch.cue(clip, EndAction::Black).unwrap();
    ch.take().unwrap();
    settle();
    assert!(px.center.load(Ordering::Relaxed) > 200, "clip in onda");
    wait_for(&rx, |e| matches!(e, Event::Ended { .. }));
    settle();
    assert_eq!(px.center.load(Ordering::Relaxed), NERO, "fine in nero");
    assert!(ch.status().black);
}

#[test]
fn pausa_seek_e_nero() {
    let _one = serial();
    let clip = &media().clip;
    let (ch, _rx, px) = channel();

    // Take un po' dopo l'avvio: i tempi della clip vanno convertiti in tempi dell'uscita,
    // altrimenti il sink (con QoS) scarta i frame come in ritardo.
    std::thread::sleep(Duration::from_secs(1));
    ch.cue(clip, EndAction::Hold).unwrap();
    ch.take().unwrap();
    settle();
    let frames = ch.program_stats().frames;
    assert!(
        frames >= 8,
        "la clip scorre: {frames} frame in 400 ms a 25 fps"
    );
    for (name, s) in ch.sink_stats() {
        assert_eq!(s.dropped, 0, "{name}: nessun buffer scartato dal sink");
    }
    let status = ch.status();
    assert!(
        status.can_pause && status.can_seek,
        "una clip ha la timeline"
    );
    ch.pause().unwrap();
    settle();
    let pos = ch.status().position.unwrap();
    settle();
    assert_eq!(
        ch.status().position.unwrap(),
        pos,
        "in pausa la posizione è ferma"
    );
    assert!(
        px.center.load(Ordering::Relaxed) > 200,
        "in pausa resta il frame"
    );

    ch.seek(Duration::from_millis(500)).unwrap();
    settle();
    let pos = ch.status().position.unwrap();
    assert!(
        pos.abs_diff(Duration::from_millis(500)) < Duration::from_millis(80),
        "{pos:?}"
    );

    ch.black().unwrap();
    settle();
    assert_eq!(px.center.load(Ordering::Relaxed), NERO);
    ch.resume().unwrap();
    settle();
    assert!(
        px.center.load(Ordering::Relaxed) > 200,
        "dopo il nero torna la clip"
    );
}

#[test]
fn nero_subito_dopo_il_take_vince() {
    let _one = serial();
    let image = &media().image;
    let (ch, _rx, px) = channel();
    ch.cue(image, EndAction::Hold).unwrap();
    ch.take().unwrap();
    ch.black().unwrap();
    settle();
    assert_eq!(px.center.load(Ordering::Relaxed), NERO);
}

#[test]
fn file_mancante_e_un_errore() {
    let _one = serial();
    let (ch, _rx, _) = channel();
    assert!(
        ch.cue(Path::new("/non/esiste.mp4"), EndAction::Hold)
            .is_err()
    );
    assert!(ch.take().is_err(), "niente da mandare in onda");
}

const SILENZIO: f32 = 0.01;

#[test]
fn audio_segue_la_clip() {
    let _one = serial();
    let clip = &media().clip;
    let (ch, rx, px) = channel();
    settle();
    assert!(px.rms() < SILENZIO, "all'avvio silenzio: {}", px.rms());

    ch.cue(clip, EndAction::Hold).unwrap();
    settle();
    assert!(px.rms() < SILENZIO, "il cue non si sente");

    ch.take().unwrap();
    eventually("tono in onda", || px.rms() > 0.2);
    let levels = wait_for(&rx, |e| matches!(e, Event::Levels(l) if l.rms[0] > -20.0));
    let Event::Levels(l) = levels else {
        unreachable!()
    };
    assert_eq!(l.rms.len(), 2, "stereo");

    ch.set_volume(0.0).unwrap();
    settle();
    assert!(px.rms() < SILENZIO, "volume della clip a zero");
    ch.set_volume(1.0).unwrap();
    ch.set_master_volume(0.0);
    settle();
    assert!(px.rms() < SILENZIO, "master a zero");
    ch.set_master_volume(1.0);

    // La clip dura un secondo: si riparte dall'inizio per le prove successive.
    ch.seek(Duration::ZERO).unwrap();
    ch.black().unwrap();
    settle();
    assert!(px.rms() < SILENZIO, "nero = silenzio");
    // Eventi vecchi via: la clip era già finita una volta prima del seek.
    while rx.try_recv().is_ok() {}
    ch.resume().unwrap();
    eventually("dopo il nero torna l'audio", || px.rms() > 0.2);

    wait_for(&rx, |e| matches!(e, Event::Ended { .. }));
    settle();
    assert!(px.rms() < SILENZIO, "hold: frame fermo, audio muto");
    assert!(px.center() > 200);
}

/// Quando un segnale si accende: i tempi dei fronti di salita, visti dal probe.
#[derive(Default)]
struct Onsets {
    on: bool,
    at: Vec<Duration>,
}

impl Onsets {
    fn feed(&mut self, on: bool, now: Duration) {
        if on && !self.on {
            self.at.push(now);
        }
        self.on = on;
    }
}

/// Video e audio della clip escono insieme. Si misura lo scarto fra ogni lampo e il bip più
/// vicino e si guarda quello centrale: sul primo frame solo, un runner lento sbaglia di
/// 100 ms e più (i probe vanno a tempo d'orologio), uno sfasamento vero resta su tutti.
#[test]
fn video_e_audio_in_sync() {
    let _one = serial();
    let clip = &media().beat;
    let px = Arc::new(Pixels::default());
    let t0 = Instant::now();
    let video = Arc::new(std::sync::Mutex::new(Onsets::default()));
    let audio = Arc::new(std::sync::Mutex::new(Onsets::default()));
    let (v, a) = (video.clone(), audio.clone());
    let mut outputs = probes(&px);
    outputs.push(Box::new(VideoProbe(Arc::new(move |data: &[u8]| {
        let on = data[(H / 2 * W + W / 2) as usize] > 200;
        v.lock().unwrap().feed(on, t0.elapsed());
    }))));
    outputs.push(Box::new(AudioProbe(Arc::new(move |samples: &[f32]| {
        a.lock().unwrap().feed(rms(samples) > 0.2, t0.elapsed());
    }))));
    let (ch, rx) = Channel::new(FORMAT, outputs).unwrap();
    ch.start().unwrap();
    settle();
    ch.cue(clip, EndAction::Hold).unwrap();
    ch.take().unwrap();
    wait_for(&rx, |e| matches!(e, Event::Ended { .. }));
    settle();
    let (video, audio) = (video.lock().unwrap(), audio.lock().unwrap());
    assert!(
        video.at.len() >= 4 && audio.at.len() >= 4,
        "lampi {:?}, bip {:?}",
        video.at,
        audio.at
    );
    let ms = |d: &Duration| d.as_millis() as i64;
    let mut diffs: Vec<i64> = video
        .at
        .iter()
        .filter_map(|v| {
            audio
                .at
                .iter()
                .map(|a| ms(a) - ms(v))
                .min_by_key(|d| d.abs())
        })
        .collect();
    diffs.sort();
    let median = diffs[diffs.len() / 2];
    assert!(
        median.abs() <= 60,
        "scarto audio-video mediano {median} ms (tutti: {diffs:?})"
    );
}

#[test]
fn inizio_fine_e_loop() {
    let _one = serial();
    let clip = &media().clip;
    let (ch, rx, px) = channel();
    settle();

    // Solo il pezzo fra 0,4 e 0,7 s: dura 300 ms e la posizione parte da zero.
    let piece = ClipOptions {
        start: Duration::from_millis(400),
        end: Some(Duration::from_millis(700)),
        ..ClipOptions::default()
    };
    ch.cue(clip, piece).unwrap();
    ch.take().unwrap();
    let started = Instant::now();
    let status = ch.status();
    assert_eq!(status.duration, Some(Duration::from_millis(300)));
    assert!(
        status.position.unwrap() < Duration::from_millis(100),
        "{status:?}"
    );
    wait_for(&rx, |e| matches!(e, Event::Ended { .. }));
    let took = started.elapsed();
    assert!(
        (Duration::from_millis(200)..Duration::from_millis(650)).contains(&took),
        "il pezzo dura 300 ms, non {took:?}"
    );

    // Loop di 400 ms: dopo un secondo e mezzo nessuna fine, e l'uscita non si ferma.
    let looping = ClipOptions {
        end: Some(Duration::from_millis(400)),
        looping: true,
        ..ClipOptions::default()
    };
    ch.cue(clip, looping).unwrap();
    ch.take().unwrap();
    while rx.try_recv().is_ok() {}
    std::thread::sleep(Duration::from_millis(1500));
    let ended = rx.try_iter().any(|e| matches!(e, Event::Ended { .. }));
    assert!(!ended, "un loop non finisce");
    let frames = ch.program_stats().frames;
    assert!(frames >= 30, "il loop scorre: {frames} frame in 1,5 s");
    assert!(ch.status().position.unwrap() <= Duration::from_millis(400));
    assert!(px.center() > 200);

    // Un seek resta dentro il loop.
    ch.seek(Duration::from_millis(300)).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(ch.status().position.unwrap() <= Duration::from_millis(400));
    assert!(!rx.try_iter().any(|e| matches!(e, Event::Ended { .. })));

    let bad = ClipOptions {
        start: Duration::from_millis(500),
        end: Some(Duration::from_millis(500)),
        ..ClipOptions::default()
    };
    assert!(ch.cue(clip, bad).is_err(), "fine prima dell'inizio");
}

/// Deck finto: ogni pagina è un grigio diverso; quella con grigio 0 non si disegna.
struct Grays(Vec<u8>);

impl Slides for Grays {
    fn pages(&self) -> usize {
        self.0.len()
    }

    fn render(&mut self, page: usize, width: u32, height: u32) -> anyhow::Result<Vec<u8>> {
        let gray = self.0[page];
        anyhow::ensure!(gray != 0, "pagina rotta");
        Ok([gray, gray, gray, 255].repeat((width * height) as usize))
    }
}

#[test]
fn slide_avanti_indietro_e_nero() {
    let _one = serial();
    let (ch, rx, px) = channel();
    let luma = |px: &Pixels| px.center.load(Ordering::Relaxed);
    // Grigi 60, 130, 200 → luma limitata (16–235) circa 68, 128, 188.
    let near = |px: &Pixels, want: u8, what: &str| {
        let got = luma(px);
        assert!(got.abs_diff(want) <= 6, "{what}: luma {got}, attesa {want}");
    };

    assert!(ch.turn(1).is_err(), "senza slide in onda");
    ch.cue_deck(
        Path::new("deck.pdf"),
        Box::new(Grays(vec![60, 130, 200, 0])),
    )
    .unwrap();
    wait_for(&rx, |e| matches!(e, Event::Cued { .. }));
    settle();
    assert_eq!(luma(&px), NERO, "il cue non va in onda");

    ch.take().unwrap();
    settle();
    near(&px, 68, "prima pagina");
    assert_eq!(ch.status().slide, Some((0, 4)));
    let status = ch.status();
    assert!(
        !status.can_pause && !status.can_seek,
        "le slide non hanno timeline"
    );
    ch.turn(1).unwrap();
    settle();
    near(&px, 128, "avanti");
    ch.page(2).unwrap();
    settle();
    near(&px, 188, "salto");
    ch.turn(-1).unwrap();
    settle();
    near(&px, 128, "indietro");

    // Ai bordi si resta; fuori dal deck è un errore.
    ch.turn(-10).unwrap();
    assert_eq!(ch.status().slide, Some((0, 4)));
    assert!(ch.page(4).is_err());
    assert!(ch.pause().is_err());
    assert!(ch.seek(Duration::ZERO).is_err());

    // Una pagina rotta non manda in nero: resta quella di prima.
    ch.page(2).unwrap();
    settle();
    ch.page(3).unwrap();
    let ev = wait_for(&rx, |e| matches!(e, Event::PageError { .. }));
    assert!(matches!(ev, Event::PageError { page: 3, .. }), "{ev:?}");
    settle();
    near(&px, 188, "pagina rotta");

    // In nero si cambia pagina senza scoprire l'uscita.
    ch.black().unwrap();
    ch.page(0).unwrap();
    settle();
    assert_eq!(luma(&px), NERO);
    ch.resume().unwrap();
    settle();
    near(&px, 68, "dopo il nero");

    ch.stop();
    settle();
    assert_eq!(luma(&px), NERO);
    assert_eq!(ch.status().slide, None);
}

/// Sorgente live di prova: un grigio che si cambia dal test. Il thread finisce quando il
/// player si chiude (`push_bgra` torna `false`) e lo dice con `ended`.
struct Gray {
    level: Arc<AtomicU8>,
    /// Se `false` non spinge frame: come una pagina ferma.
    sending: Arc<std::sync::atomic::AtomicBool>,
    ended: Arc<std::sync::atomic::AtomicBool>,
    /// Righe con riempimento, come fa la cattura vera.
    padded: bool,
    silent: bool,
    /// Manda anche un tono a 440 Hz (ampiezza 0,5, stereo, 48 kHz) a pezzi da 10 ms.
    tone: bool,
}

impl LiveSource for Gray {
    fn start(&mut self, feed: LiveFeed) -> anyhow::Result<()> {
        if self.silent {
            return Ok(());
        }
        let (level, sending, ended) =
            (self.level.clone(), self.sending.clone(), self.ended.clone());
        let stride = if self.padded { 640 + 64 } else { 640 };
        if self.tone {
            let (feed, ended) = (feed.clone(), self.ended.clone());
            std::thread::spawn(move || {
                let mut n = 0u64;
                let start = Instant::now();
                loop {
                    // 480 frame ogni 10 ms, a ritmo di orologio.
                    let chunk: Vec<f32> = (0..480)
                        .flat_map(|i| {
                            let t = (n * 480 + i) as f32 / 48_000.0;
                            let v = 0.5 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
                            [v, v]
                        })
                        .collect();
                    if !feed.push_audio(&chunk, 2, 48_000) {
                        break;
                    }
                    n += 1;
                    let due = start + Duration::from_millis(10 * n);
                    std::thread::sleep(due.saturating_duration_since(Instant::now()));
                }
                let _ = ended;
            });
        }
        std::thread::spawn(move || {
            // 160×90: più piccolo dell'uscita, deve finire al centro con le bande.
            let mut frame = vec![0u8; stride * 90];
            loop {
                if sending.load(Ordering::Relaxed) {
                    frame.fill(level.load(Ordering::Relaxed));
                    if !feed.push_bgra(160, 90, stride, &frame) {
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(33));
            }
            ended.store(true, Ordering::Relaxed);
        });
        Ok(())
    }

    fn has_audio(&self) -> bool {
        self.tone
    }
}

fn gray(level: u8, padded: bool) -> Gray {
    Gray {
        level: Arc::new(AtomicU8::new(level)),
        sending: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        ended: Arc::default(),
        padded,
        silent: false,
        tone: false,
    }
}

#[test]
fn sorgente_live_cue_take_ferma_e_stop() {
    let _one = serial();
    let (ch, rx, px) = channel();
    let near = |px: &Pixels, want: u8, what: &str| {
        eventually(&format!("{what}: luma attesa {want}"), || {
            px.center().abs_diff(want) <= 6
        });
    };
    for padded in [false, true] {
        let src = gray(130, padded);
        let (level, sending, ended) = (src.level.clone(), src.sending.clone(), src.ended.clone());
        let prepared = ch
            .prepare_live(Path::new("https://esempio.test/pagina"), Box::new(src))
            .unwrap();
        ch.install(prepared);
        wait_for(&rx, |e| matches!(e, Event::Cued { .. }));
        settle();
        assert_eq!(px.center(), NERO, "il cue non va in onda");

        ch.take().unwrap();
        settle();
        near(&px, 128, "dopo il take");
        let status = ch.status();
        assert!(
            !status.can_pause && !status.can_seek,
            "il live non ha timeline"
        );
        assert!(ch.pause().is_err() && ch.seek(Duration::ZERO).is_err());
        assert!(ch.turn(1).is_err(), "non è un deck");

        // Il frame nuovo sostituisce il vecchio.
        level.store(200, Ordering::Relaxed);
        settle();
        near(&px, 188, "frame nuovo");

        // Una pagina ferma non manda frame: l'uscita tiene l'ultimo.
        sending.store(false, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(1200));
        near(&px, 188, "pagina ferma");

        ch.stop();
        settle();
        assert_eq!(px.center(), NERO);
        assert!(
            !ended.load(Ordering::Relaxed),
            "la clip è ancora fra le pronte o in onda?"
        );
        // Buttare la clip ferma la sorgente.
        sending.store(true, Ordering::Relaxed);
        ch.cue(&media().image, ClipOptions::default()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ended.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            ended.load(Ordering::Relaxed),
            "la sorgente non si è fermata"
        );
    }
}

#[test]
fn sorgente_live_senza_frame_e_un_errore() {
    let _one = serial();
    let (ch, _rx, _px) = channel();
    let mut src = gray(0, false);
    src.silent = true;
    let t0 = Instant::now();
    let err = ch
        .prepare_live(Path::new("https://esempio.test"), Box::new(src))
        .err()
        .expect("senza frame deve fallire");
    assert!(format!("{err:#}").contains("non manda immagini"), "{err:#}");
    assert!(t0.elapsed() < Duration::from_secs(15));
}

#[test]
fn sorgente_live_con_audio() {
    let _one = serial();
    let (ch, _rx, px) = channel();
    let mut src = gray(130, false);
    src.tone = true;
    let ended = src.ended.clone();
    ch.install(
        ch.prepare_live(Path::new("https://esempio.test/audio"), Box::new(src))
            .unwrap(),
    );
    settle();
    assert!(px.rms() < SILENZIO, "il cue non si sente: {}", px.rms());

    ch.take().unwrap();
    eventually("tono in onda", || px.rms() > 0.2);
    // Il volume della clip agisce anche sul live.
    ch.set_volume(0.0).unwrap();
    settle();
    assert!(px.rms() < SILENZIO, "volume a zero");
    ch.set_volume(1.0).unwrap();
    eventually("volume di nuovo a 1", || px.rms() > 0.2);

    ch.black().unwrap();
    settle();
    assert!(px.rms() < SILENZIO, "nero = silenzio");
    ch.stop();
    ch.cue(&media().image, ClipOptions::default()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ended.load(Ordering::Relaxed) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
}

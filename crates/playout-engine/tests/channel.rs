//! Prova del canale senza finestra: l'uscita va in un probe che legge la luma dei pixel.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;
use playout_core::config::OutputFormat;
use playout_engine::{Channel, EndAction, Event, OutputSink};

const W: u32 = 320;
const H: u32 = 180;
const NERO: u8 = 16;

/// Luma al centro e sul bordo sinistro dell'ultimo frame in uscita.
#[derive(Default)]
struct Pixels {
    center: AtomicU8,
    left: AtomicU8,
}

fn channel() -> (Channel, Receiver<Event>, Arc<Pixels>) {
    let px = Arc::new(Pixels::default());
    let probe = px.clone();
    let sink = OutputSink::Probe(Arc::new(move |data: &[u8]| {
        let row = (H / 2 * W) as usize;
        probe
            .center
            .store(data[row + W as usize / 2], Ordering::Relaxed);
        probe.left.store(data[row + 5], Ordering::Relaxed);
    }));
    let format = OutputFormat {
        width: W,
        height: H,
        fps: 25,
    };
    let (ch, rx) = Channel::new(format, sink).expect("canale");
    ch.start().expect("avvio");
    (ch, rx, px)
}

/// Clip e immagine di prova, generate una volta per tutti i test (che girano in parallelo).
struct Media {
    clip: PathBuf,
    image: PathBuf,
}

fn media() -> &'static Media {
    static MEDIA: OnceLock<Media> = OnceLock::new();
    MEDIA.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("playout-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Media {
            clip: white_clip(&dir),
            image: red_square(&dir),
        }
    })
}

fn render(description: &str, out: &Path) {
    playout_engine::init().unwrap();
    // Il percorso va come proprietà: nel testo della pipeline le `\` di Windows sono escape.
    let p = gst::parse::launch(&format!("{description} ! filesink name=out"))
        .unwrap()
        .downcast::<gst::Bin>()
        .unwrap();
    p.by_name("out").unwrap().set_property("location", out);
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

/// Clip bianca 16:9 di un secondo.
fn white_clip(dir: &Path) -> PathBuf {
    let out = dir.join("bianco.avi");
    render(
        "videotestsrc num-buffers=25 pattern=white \
         ! video/x-raw,width=640,height=360,framerate=25/1 ! jpegenc ! avimux",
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

#[test]
fn cue_take_hold_nero() {
    let Media { clip, image } = media();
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
    assert_eq!(ch.sink_stats().dropped, 0, "nessun frame scartato dal sink");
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
    let (ch, _rx, _) = channel();
    assert!(
        ch.cue(Path::new("/non/esiste.mp4"), EndAction::Hold)
            .is_err()
    );
    assert!(ch.take().is_err(), "niente da mandare in onda");
}

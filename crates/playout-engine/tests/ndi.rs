//! Prova dell'uscita NDI: il canale manda una clip con tono, un ricevitore NDI nello stesso
//! processo la riceve e controlla che video e audio arrivino insieme.
//!
//! Serve il runtime NDI: senza (per esempio in CI) il test non fa niente.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use playout_core::config::OutputFormat;
use playout_engine::{Channel, EndAction, Event, Ndi, OutputTarget};

const W: u32 = 320;
const H: u32 = 180;

fn clip(dir: &Path) -> PathBuf {
    let out = dir.join("ndi.avi");
    let p = gst::parse::launch(
        "audiotestsrc num-buffers=50 samplesperbuffer=1920 wave=sine volume=0.5 \
         ! audio/x-raw,format=S16LE,rate=48000,channels=2 ! mux. \
         videotestsrc num-buffers=50 pattern=white \
         ! video/x-raw,width=640,height=360,framerate=25/1 ! jpegenc ! avimux name=mux \
         ! filesink name=out",
    )
    .unwrap()
    .downcast::<gst::Bin>()
    .unwrap();
    p.by_name("out").unwrap().set_property("location", &out);
    p.set_state(gst::State::Playing).unwrap();
    let msg = p
        .bus()
        .unwrap()
        .timed_pop_filtered(
            gst::ClockTime::from_seconds(20),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        )
        .unwrap();
    assert!(matches!(msg.view(), gst::MessageView::Eos(_)), "{msg:?}");
    p.set_state(gst::State::Null).unwrap();
    out
}

/// Cerca la sorgente NDI che finisce con `(name)` e crea il suo `ndisrc`.
fn find_source(name: &str) -> gst::Element {
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Source/Network"), None);
    monitor.start().unwrap();
    let suffix = format!("({name})");
    let started = Instant::now();
    let device = loop {
        if let Some(d) = monitor
            .devices()
            .into_iter()
            .find(|d| d.display_name().ends_with(&suffix))
        {
            break d;
        }
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "sorgente NDI {suffix} non trovata"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    monitor.stop();
    device.create_element(None).unwrap()
}

/// Primo PTS a cui il ricevitore vede il bianco e sente il tono.
#[derive(Default)]
struct Seen {
    video: Option<gst::ClockTime>,
    audio: Option<gst::ClockTime>,
}

fn handoff(
    sink: &gst::Element,
    seen: &Arc<Mutex<Seen>>,
    check: impl Fn(&[u8]) -> bool + Send + Sync + 'static,
    slot: fn(&mut Seen) -> &mut Option<gst::ClockTime>,
) {
    let seen = seen.clone();
    sink.connect("handoff", false, move |args| {
        let buffer = args[1].get::<gst::Buffer>().unwrap();
        let map = buffer.map_readable().unwrap();
        if check(map.as_slice()) {
            let mut s = seen.lock().unwrap();
            slot(&mut s).get_or_insert(buffer.pts().unwrap_or_default());
        }
        None
    });
}

#[test]
fn ndi_porta_video_e_audio_in_sync() {
    if playout_engine::ndi_runtime() != Some(true) {
        eprintln!("runtime NDI assente: test saltato");
        return;
    }
    let dir = std::env::temp_dir().join(format!("playout-ndi-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let clip = clip(&dir);

    let name = format!("playout-test-{}", std::process::id());
    let format = OutputFormat {
        width: W,
        height: H,
        fps: 25,
    };
    let outputs: Vec<Box<dyn OutputTarget>> = vec![Box::new(Ndi { name: name.clone() })];
    let (ch, rx) = Channel::new(format, outputs).unwrap();
    ch.start().unwrap();

    let receiver = gst::parse::launch(
        "ndisrcdemux name=demux \
         demux.video ! queue ! videoconvert ! video/x-raw,format=GRAY8 \
         ! fakesink name=video signal-handoffs=true sync=false \
         demux.audio ! queue ! audioconvert ! audio/x-raw,format=F32LE \
         ! fakesink name=audio signal-handoffs=true sync=false",
    )
    .unwrap()
    .downcast::<gst::Pipeline>()
    .unwrap();
    let src = find_source(&name);
    receiver.add(&src).unwrap();
    src.link(&receiver.by_name("demux").unwrap()).unwrap();

    let seen = Arc::new(Mutex::new(Seen::default()));
    let center = (H / 2 * W + W / 2) as usize;
    handoff(
        &receiver.by_name("video").unwrap(),
        &seen,
        move |d| d.get(center).is_some_and(|&y| y > 200),
        |s| &mut s.video,
    );
    handoff(
        &receiver.by_name("audio").unwrap(),
        &seen,
        |d| {
            let n = d.len() / 4;
            let sum: f32 = d
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| f32::from_ne_bytes(*b).powi(2))
                .sum();
            n > 0 && (sum / n as f32).sqrt() > 0.2
        },
        |s| &mut s.audio,
    );
    receiver.set_state(gst::State::Playing).unwrap();
    std::thread::sleep(Duration::from_secs(1));

    ch.cue(&clip, EndAction::Hold).unwrap();
    ch.take().unwrap();
    loop {
        match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::Ended { .. } => break,
            Event::Error { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    receiver.set_state(gst::State::Null).unwrap();

    let stats = ch.sink_stats();
    let s = seen.lock().unwrap();
    let video = s.video.expect("il ricevitore non ha visto il video");
    let audio = s.audio.expect("il ricevitore non ha sentito l'audio");
    let diff = Duration::from(video).abs_diff(Duration::from(audio));
    eprintln!("NDI: video {video}, audio {audio}, scarto {diff:?}; sink {stats:?}");
    assert!(diff <= Duration::from_millis(45), "scarto A/V {diff:?}");
    for (name, s) in stats {
        assert_eq!(s.dropped, 0, "{name}: buffer scartati");
    }
}

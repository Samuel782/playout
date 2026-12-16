//! Aiuti per i test del crate: un'app con un progetto vero, un canale su un probe e un
//! cancello per rendere lento un cue.

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;
use playout_core::Project;
use playout_core::config::OutputFormat;
use playout_engine::{Channel, LiveFeed, LiveSource, VideoProbe, WebHost};

use crate::app::App;

const FORMAT: OutputFormat = OutputFormat {
    width: 320,
    height: 180,
    fps: 25,
};

/// Quanto aspetta un cancello prima di dare il test per perso.
const PATIENCE: Duration = Duration::from_secs(20);

/// Un cancello: chi lo raggiunge ([`Gate::wait`]) aspetta che il test lo apra.
#[derive(Default)]
pub(crate) struct Gate {
    /// Qualcuno è arrivato, il cancello è aperto.
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}

impl Gate {
    pub(crate) fn closed() -> Arc<Self> {
        Arc::default()
    }

    /// Lo chiama il cue: segna che è arrivato e aspetta l'apertura.
    pub(crate) fn wait(&self) {
        let mut st = self.state.lock().unwrap();
        st.0 = true;
        self.changed.notify_all();
        let (_st, timeout) = self
            .changed
            .wait_timeout_while(st, PATIENCE, |s| !s.1)
            .unwrap();
        assert!(!timeout.timed_out(), "il cancello non si è aperto");
    }

    /// Lo chiama il test: aspetta che il cue sia arrivato al cancello.
    pub(crate) fn arrived(&self) {
        let st = self.state.lock().unwrap();
        let (_st, timeout) = self
            .changed
            .wait_timeout_while(st, PATIENCE, |s| !s.0)
            .unwrap();
        assert!(!timeout.timed_out(), "il cue non è arrivato al cancello");
    }

    pub(crate) fn open(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}

fn render(description: &str, out: &Path) {
    gst::init().unwrap();
    let p = gst::parse::launch(&format!("{description} ! filesink name=out"))
        .unwrap()
        .downcast::<gst::Bin>()
        .unwrap();
    p.by_name("out").unwrap().set_property("location", out);
    p.set_state(gst::State::Playing).unwrap();
    let msg = p
        .bus()
        .unwrap()
        .timed_pop_filtered(
            gst::ClockTime::from_seconds(20),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        )
        .expect("timeout generando il media");
    assert!(matches!(msg.view(), gst::MessageView::Eos(_)), "{msg:?}");
    p.set_state(gst::State::Null).unwrap();
}

/// Un'app con un progetto di tre contributi (la stessa clip di due secondi) e l'uscita su
/// un probe. Restituisce l'app e gli id dei contributi.
pub(crate) fn app(name: &str) -> (Arc<App>, [String; 3]) {
    let root = std::env::temp_dir().join(format!("playout-unit-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let clip = root.join("clip.avi");
    render(
        "videotestsrc num-buffers=50 ! video/x-raw,width=320,height=180,framerate=25/1 \
         ! jpegenc ! avimux",
        &clip,
    );
    let dir = root.join("evento.playout");
    let mut p = Project::create(&dir, "Prova", FORMAT).unwrap();
    let media = playout_media::ingest(&dir, &mut p, &clip).unwrap();
    p.add_room("Sala");
    p.add_session("Sala", "Mattina").unwrap();
    p.add_panel("Mattina", "Apertura", None, None).unwrap();
    p.add_speaker("Apertura", "Mario", None, None).unwrap();
    let mut item = || p.add_item("Mario", media.clone()).unwrap().id.clone();
    let items = [item(), item(), item()];
    p.save(&dir).unwrap();

    let (channel, events) =
        Channel::new(FORMAT, vec![Box::new(VideoProbe(Arc::new(|_| {})))]).expect("canale");
    channel.start().unwrap();
    (App::new(dir, p, channel, events, None), items)
}

/// Un host web finto: ogni pagina è un grigio che arriva a 30 fps.
#[derive(Default)]
pub(crate) struct FakeWeb {
    /// L'ultima sezione chiesta all'host.
    pub last_section: std::sync::Mutex<Option<Option<playout_core::section::Section>>>,
}

struct GraySource;

impl LiveSource for GraySource {
    fn start(&mut self, feed: LiveFeed) -> anyhow::Result<()> {
        std::thread::spawn(move || {
            let frame = vec![128u8; 160 * 90 * 4];
            while feed.push_bgra(160, 90, 160 * 4, &frame) {
                std::thread::sleep(Duration::from_millis(33));
            }
        });
        Ok(())
    }
}

impl WebHost for FakeWeb {
    fn source(
        &self,
        _url: &str,
        section: Option<playout_core::section::Section>,
    ) -> anyhow::Result<Box<dyn LiveSource>> {
        *self.last_section.lock().unwrap() = Some(section);
        Ok(Box::new(GraySource))
    }
}

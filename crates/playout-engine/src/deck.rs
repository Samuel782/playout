//! Player di un deck di slide: un solo frame fermo, che si sostituisce quando si cambia
//! pagina.
//!
//! ```text
//! appsrc (RGBA) ─ videoconvert ─ caps ─ imagefreeze allow-replace is-live ─ intersink
//! ```
//!
//! `imagefreeze` è live: produce ogni frame al suo momento. Altrimenti si porta avanti di
//! due frame, e il cambio pagina aspetta che escano quelli vecchi.
//!
//! Le pagine le disegna un thread del deck, così un cambio pagina non blocca il canale: il
//! thread va sempre all'ultima pagina chiesta (chi preme tre volte non aspetta le pagine di
//! mezzo) e intanto prepara quelle vicine.

use std::collections::HashMap;
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use gst::prelude::*;
use gstreamer as gst;
use playout_core::config::OutputFormat;
use playout_core::slides::Slides;

use crate::lock;
use crate::output::raw_caps;
use crate::player::no_eos;

/// Pagine tenute in memoria dietro e davanti a quella corrente. L'ordine in cui si
/// preparano è in [`Worker::to_prepare`].
const BEHIND: usize = 2;
const AHEAD: usize = 3;

struct Want {
    page: usize,
    stop: bool,
}

type Shared = Arc<(Mutex<Want>, Condvar)>;

/// Il comando del thread di disegno. Quando si butta, il thread finisce da solo.
pub(crate) struct Deck {
    shared: Shared,
    pages: usize,
}

impl Deck {
    /// Crea la pipeline con la prima pagina e avvia il thread di disegno. `on_error` riceve
    /// le pagine che non si disegnano: in uscita resta quella di prima.
    pub(crate) fn open(
        producer: &str,
        mut slides: Box<dyn Slides>,
        format: OutputFormat,
        on_error: impl Fn(usize, String) + Send + 'static,
    ) -> Result<(Self, gst::Pipeline)> {
        let pages = slides.pages();
        if pages == 0 {
            bail!("il deck non ha pagine");
        }
        let (width, height) = (format.width, format.height);
        // La prima pagina si disegna qui: se il file non va, lo si sa al cue.
        let first = render(slides.as_mut(), 0, format).context("prima pagina")?;

        let pipeline = gst::parse::launch(&format!(
            "appsrc name=src format=time \
             caps=video/x-raw,format=RGBA,width={width},height={height},framerate=0/1 \
             ! videoconvert n-threads=0 ! {caps} ! imagefreeze allow-replace=true is-live=true \
             ! video/x-raw,framerate={fps}/1 ! intersink name=out sync=true producer-name={producer}",
            caps = raw_caps(format),
            fps = format.fps,
        ))
        .context("creazione del player delle slide")?
        .downcast::<gst::Pipeline>()
        .map_err(|_| anyhow!("il player non è una pipeline"))?;
        pipeline.set_property("name", producer);
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        no_eos(&pipeline.by_name("out").context("intersink")?);
        let src = pipeline.by_name("src").context("appsrc")?;

        let shared: Shared = Arc::new((
            Mutex::new(Want {
                page: 0,
                stop: false,
            }),
            Condvar::new(),
        ));
        push(&src, &first)?;
        let worker = Worker {
            slides,
            format,
            src: src.downgrade(),
            shared: shared.clone(),
            frames: HashMap::from([(0, first)]),
            failed: HashSet::new(),
            shown: 0,
        };
        std::thread::Builder::new()
            .name(format!("{producer}-slides"))
            .spawn(move || worker.run(on_error))?;
        Ok((Self { shared, pages }, pipeline))
    }

    pub(crate) fn pages(&self) -> usize {
        self.pages
    }

    /// La pagina chiesta (da 0).
    pub(crate) fn page(&self) -> usize {
        lock(&self.shared.0).page
    }

    /// Chiede la pagina `page`; torna subito.
    pub(crate) fn go(&self, page: usize) -> Result<()> {
        if page >= self.pages {
            bail!("pagina {} di {}", page + 1, self.pages);
        }
        lock(&self.shared.0).page = page;
        self.shared.1.notify_one();
        Ok(())
    }
}

impl Drop for Deck {
    fn drop(&mut self) {
        // Niente join: un disegno in corso non deve fermare chi cambia contributo.
        lock(&self.shared.0).stop = true;
        self.shared.1.notify_one();
    }
}

struct Worker {
    slides: Box<dyn Slides>,
    format: OutputFormat,
    src: gst::glib::WeakRef<gst::Element>,
    shared: Shared,
    frames: HashMap<usize, gst::Buffer>,
    /// Pagine che non si disegnano: non si ritentano in anticipo.
    failed: HashSet<usize>,
    /// Ultima pagina chiesta e servita.
    shown: usize,
}

impl Worker {
    fn run(mut self, on_error: impl Fn(usize, String)) {
        loop {
            let target = {
                let want = lock(&self.shared.0);
                if want.stop {
                    return;
                }
                want.page
            };
            self.frames
                .retain(|&p, _| p == self.shown || (p + BEHIND >= target && p <= target + AHEAD));
            if target != self.shown {
                if let Err(e) = self.show(target) {
                    on_error(target, format!("{e:#}"));
                }
                self.shown = target;
            } else if let Some(next) = self.to_prepare(target) {
                if self.prepare(next).is_err() {
                    self.failed.insert(next);
                }
            } else {
                let (want, changed) = &*self.shared;
                let guard = lock(want);
                let _unused = changed
                    .wait_while(guard, |w| !w.stop && w.page == self.shown)
                    .unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    fn show(&mut self, page: usize) -> Result<()> {
        self.prepare(page)?;
        // Se intanto è stata chiesta un'altra pagina, questa non serve più.
        if lock(&self.shared.0).page != page {
            return Ok(());
        }
        let src = self.src.upgrade().context("il player è chiuso")?;
        push(&src, &self.frames[&page])
    }

    fn prepare(&mut self, page: usize) -> Result<()> {
        if !self.frames.contains_key(&page) {
            let frame = render(self.slides.as_mut(), page, self.format)?;
            self.frames.insert(page, frame);
        }
        Ok(())
    }

    /// La prossima pagina da preparare: prima quelle in avanti.
    fn to_prepare(&self, current: usize) -> Option<usize> {
        [
            Some(current + 1),
            Some(current + 2),
            current.checked_sub(1),
            Some(current + 3),
        ]
        .into_iter()
        .flatten()
        .find(|p| {
            *p < self.slides.pages() && !self.frames.contains_key(p) && !self.failed.contains(p)
        })
    }
}

fn render(slides: &mut dyn Slides, page: usize, format: OutputFormat) -> Result<gst::Buffer> {
    let (width, height) = (format.width, format.height);
    // Un PDF strano non deve fermare il deck.
    let rgba = catch_unwind(AssertUnwindSafe(|| slides.render(page, width, height)))
        .map_err(|_| anyhow!("il disegno della pagina è andato in errore"))??;
    if rgba.len() != width as usize * height as usize * 4 {
        bail!("frame di dimensioni sbagliate");
    }
    Ok(gst::Buffer::from_slice(rgba))
}

fn push(src: &gst::Element, frame: &gst::Buffer) -> Result<()> {
    let flow: gst::FlowReturn = src.emit_by_name("push-buffer", &[&frame.copy()]);
    if flow != gst::FlowReturn::Ok {
        bail!("frame rifiutato: {flow:?}");
    }
    Ok(())
}

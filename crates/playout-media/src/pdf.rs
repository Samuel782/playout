//! Deck PDF: lettura, disegno delle pagine con hayro, controlli e miniatura.

use std::collections::BTreeSet;
use std::io::Read;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use gstreamer as gst;
use gstreamer::prelude::*;
use hayro::hayro_interpret::font::FontQuery;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{InterpreterSettings, InterpreterWarning};
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::kurbo::{Affine, Rect};
use hayro::vello_cpu::color::palette::css::{BLACK, WHITE};
use hayro::vello_cpu::peniko::ImageAlphaType;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};
use playout_core::config::OutputFormat;
use playout_core::preflight::{self, MediaInfo, MediaKind, VideoInfo};
use playout_core::project::Media;
use playout_core::slides::Slides;

use crate::THUMB_WIDTH;

/// Il file è un PDF? Guarda il contenuto, non il nome.
pub fn is_pdf(path: &Path) -> bool {
    let mut head = [0u8; 1024];
    let n = std::fs::File::open(path)
        .and_then(|mut f| f.read(&mut head))
        .unwrap_or(0);
    head[..n].windows(5).any(|w| w == b"%PDF-")
}

/// Un PDF aperto. Le pagine si disegnano una alla volta, senza tenere cache: così la
/// memoria non cresce con il deck.
pub struct PdfDeck {
    pdf: Pdf,
    settings: InterpreterSettings,
    /// Problemi incontrati disegnando.
    problems: Arc<Mutex<BTreeSet<&'static str>>>,
}

impl PdfDeck {
    pub fn open(path: &Path) -> Result<Self> {
        guard(|| Self::read(path))
    }

    fn read(path: &Path) -> Result<Self> {
        let data = std::fs::read(path).with_context(|| format!("lettura di {}", path.display()))?;
        let pdf = match Pdf::new(data) {
            Ok(pdf) => pdf,
            Err(LoadPdfError::Decryption(_)) => bail!("PDF protetto da password"),
            Err(LoadPdfError::Invalid) => bail!("PDF non valido o rovinato"),
        };
        if pdf.pages().is_empty() {
            bail!("PDF senza pagine");
        }

        let problems: Arc<Mutex<BTreeSet<&'static str>>> = Arc::default();
        let mut settings = InterpreterSettings::default();
        let found = problems.clone();
        settings.warning_sink = Arc::new(move |w| {
            note(
                &found,
                match w {
                    InterpreterWarning::UnsupportedFont => "font non supportato",
                    InterpreterWarning::ImageDecodeFailure => "un'immagine non si legge",
                    InterpreterWarning::UnresolvedAnnotationAppearance => {
                        "un'annotazione non si vede"
                    }
                    _ => "qualcosa non si disegna",
                },
            )
        });
        let default = settings.font_resolver.clone();
        let found = problems.clone();
        settings.font_resolver = Arc::new(move |query| {
            if matches!(query, FontQuery::Fallback(_)) {
                note(&found, "font non incorporato: sostituito");
            }
            default(query)
        });
        Ok(Self {
            pdf,
            settings,
            problems,
        })
    }

    /// Larghezza e altezza della pagina in punti, già ruotata.
    fn size(&self, page: usize) -> Result<(f32, f32)> {
        let page = self.pdf.pages().get(page).context("pagina che non c'è")?;
        let (w, h) = page.render_dimensions();
        if !(w >= 1.0 && h >= 1.0) {
            bail!("pagina senza dimensioni");
        }
        Ok((w, h))
    }

    fn problems(&self) -> Vec<&'static str> {
        self.problems
            .lock()
            .map(|p| p.iter().copied().collect())
            .unwrap_or_default()
    }
}

/// hayro è giovane: un PDF rovinato può mandarlo in panic, che qui diventa un errore.
fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| bail!("PDF rovinato o non supportato"))
}

fn note(problems: &Mutex<BTreeSet<&'static str>>, what: &'static str) {
    if let Ok(mut p) = problems.lock() {
        p.insert(what);
    }
}

impl Slides for PdfDeck {
    fn pages(&self) -> usize {
        self.pdf.pages().len()
    }

    fn render(&mut self, index: usize, width: u32, height: u32) -> Result<Vec<u8>> {
        guard(|| self.draw(&RenderCache::new(), index, width, height))
    }
}

impl PdfDeck {
    fn draw<'a>(
        &'a self,
        cache: &RenderCache<'a>,
        index: usize,
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>> {
        let (pw, ph) = self.size(index)?;
        let page = &self.pdf.pages()[index];
        let (w, h) = (u16::try_from(width)?, u16::try_from(height)?);
        let scale = (width as f64 / pw as f64).min(height as f64 / ph as f64);
        let (sw, sh) = (pw as f64 * scale, ph as f64 * scale);
        let (x, y) = ((width as f64 - sw) / 2.0, (height as f64 - sh) / 2.0);

        let mut ctx = RenderContext::new(w, h);
        // Il foglio bianco: il PDF non lo disegna.
        ctx.set_paint(WHITE);
        ctx.fill_rect(&Rect::new(x, y, x + sw, y + sh));
        let transform = Affine::translate((x, y))
            * Affine::scale(scale)
            * page.initial_transform(true).to_kurbo();
        render_into(
            page,
            cache,
            &self.settings,
            &RenderSettings::default(),
            &mut ctx,
            transform,
        );
        ctx.flush();
        let mut pixmap = Pixmap::new(w, h);
        ctx.render_with(
            &mut pixmap,
            &mut Resources::default(),
            RasterizerSettings {
                target_init: TargetInit::Clear(BLACK),
                ..Default::default()
            },
        );
        // La pagina è opaca: premoltiplicata o no è uguale.
        Ok(pixmap.take_rgba8(ImageAlphaType::AlphaPremultiplied))
    }
}

/// Riempie info e preflight di un deck e ne fa la miniatura (pagina 1). Disegna in piccolo
/// tutte le pagine, per trovare i problemi prima di andare in onda.
pub(crate) fn analyze(path: &Path, thumb: &Path, format: &OutputFormat, media: &mut Media) {
    if let Err(e) = guard(|| check(path, thumb, format, media)) {
        media.preflight.error(format!("non si legge: {e:#}"));
    }
}

fn check(path: &Path, thumb: &Path, format: &OutputFormat, media: &mut Media) -> Result<()> {
    let deck = PdfDeck::open(path)?;
    let (pw, ph) = deck.size(0)?;
    let info = MediaInfo {
        kind: MediaKind::Pdf,
        container: None,
        duration_ms: None,
        pages: Some(u32::try_from(deck.pages())?),
        video: Some(VideoInfo {
            codec: "PDF".into(),
            width: pw.round() as u32,
            height: ph.round() as u32,
            fps_num: 0,
            fps_den: 1,
            interlaced: false,
        }),
        audio: None,
    };
    media.preflight = preflight::check(&info, format);
    media.info = Some(info);

    // Qui la cache si condivide fra le pagine e si butta alla fine.
    let cache = RenderCache::new();
    for page in 0..deck.pages() {
        let drawn = deck.size(page).and_then(|(pw, ph)| {
            let height =
                ((THUMB_WIDTH as f32 * ph / pw).round() as u32).clamp(2, 4 * THUMB_WIDTH) & !1;
            let rgba = guard(|| deck.draw(&cache, page, THUMB_WIDTH, height))?;
            if page == 0 {
                write_jpeg(rgba, THUMB_WIDTH, height, thumb)?;
            }
            Ok(())
        });
        if let Err(e) = drawn {
            media
                .preflight
                .error(format!("pagina {} non si disegna: {e:#}", page + 1));
        }
    }
    for problem in deck.problems() {
        media
            .preflight
            .warn(format!("{problem}: controlla le slide"));
    }
    Ok(())
}

fn write_jpeg(rgba: Vec<u8>, width: u32, height: u32, out: &Path) -> Result<()> {
    gst::init()?;
    let pipeline = gst::parse::launch(&format!(
        "appsrc name=src format=time caps=video/x-raw,format=RGBA,width={width},height={height},framerate=1/1 \
         ! videoconvert ! jpegenc ! fakesink name=jpeg enable-last-sample=true"
    ))?
    .downcast::<gst::Pipeline>()
    .map_err(|_| anyhow::anyhow!("non è una pipeline"))?;
    let result = (|| {
        let src = pipeline.by_name("src").context("appsrc")?;
        pipeline.set_state(gst::State::Paused)?;
        let flow: gst::FlowReturn =
            src.emit_by_name("push-buffer", &[&gst::Buffer::from_slice(rgba)]);
        if flow != gst::FlowReturn::Ok {
            bail!("miniatura rifiutata: {flow:?}");
        }
        crate::wait_preroll(pipeline.upcast_ref())?;
        crate::save_last_sample(&pipeline.by_name("jpeg").context("fakesink")?, out)
    })();
    let _ = pipeline.set_state(gst::State::Null);
    result
}

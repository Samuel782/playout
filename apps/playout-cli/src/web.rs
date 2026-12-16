//! Pagine web come sorgente live: la finestra della pagina sta nello stesso loop della
//! finestra d'uscita (sul main thread), la cattura gira su thread del sistema e spinge i
//! frame al motore.
//!
//! ```text
//! thread del motore                       main thread (loop tao)
//!  WebSource::start ── Ui::OpenWeb ──────▶ finestra + webview
//!                   ◀─ CaptureTarget ───── pagina caricata
//!  Capture::start ─▶ LiveFeed::push_bgra
//!  (Drop) ──────────── Ui::CloseWeb ─────▶ finestra chiusa
//! ```
//!
//! Una sola finestra web alla volta, solo video, solo Mac per ora.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use playout_core::config::OutputFormat;
use playout_core::section::Section;
use playout_engine::{LiveFeed, LiveSource, WebHost};
use playout_web::capture::{Capture, CaptureConfig, CaptureTarget, FrameSink, VideoFrame};
use tao::dpi::PhysicalSize;
use tao::event_loop::{EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Window, WindowBuilder};
use wry::{PageLoadEvent, WebView, WebViewBuilder};

/// Toglie le barre di scorrimento dalla pagina (la pagina resta scorrevole).
const HIDE_SCROLLBARS: &str = r#"
(() => {
  const css = 'html{scrollbar-width:none}::-webkit-scrollbar{display:none}';
  const add = () => {
    const el = document.createElement('style');
    el.textContent = css;
    (document.head || document.documentElement).appendChild(el);
  };
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', add);
  else add();
})();
"#;

/// Quanto si aspetta che la pagina si carichi.
const LOAD_TIMEOUT: Duration = Duration::from_secs(20);

/// Gli eventi che arrivano al loop dall'esterno.
pub enum Ui {
    /// Esce dal loop.
    Quit,
    /// Apre la finestra di una pagina; il risultato torna su `reply` a pagina caricata.
    OpenWeb {
        id: u64,
        url: String,
        section: Option<Section>,
        reply: Sender<Result<CaptureTarget, String>>,
    },
    /// La pagina `id` ha finito di caricarsi.
    WebLoaded(u64),
    /// Chiude la finestra della pagina `id` (se è ancora quella aperta).
    CloseWeb(u64),
}

/// La finestra web aperta, sul main thread.
pub struct WebSlot {
    id: u64,
    window: Window,
    webview: WebView,
    /// Dove dire che la pagina è pronta; si usa una volta.
    reply: Option<Sender<Result<CaptureTarget, String>>>,
}

/// Il main thread apre la finestra della pagina. Con `slot` già pieno rifiuta: c'è una
/// sola finestra web.
pub fn open_web(
    target: &EventLoopWindowTarget<Ui>,
    proxy: &EventLoopProxy<Ui>,
    slot: &mut Option<WebSlot>,
    size: (u32, u32),
    request: Ui,
) {
    let Ui::OpenWeb {
        id,
        url,
        section,
        reply,
    } = request
    else {
        return;
    };
    if slot.is_some() {
        let _ = reply.send(Err(
            "c'è già una pagina web aperta: se ne usa una alla volta".into(),
        ));
        return;
    }
    match build(target, proxy, id, &url, section.as_ref(), size) {
        Ok((window, webview)) => {
            *slot = Some(WebSlot {
                id,
                window,
                webview,
                reply: Some(reply),
            });
        }
        Err(e) => {
            let _ = reply.send(Err(format!("{e:#}")));
        }
    }
}

fn build(
    target: &EventLoopWindowTarget<Ui>,
    proxy: &EventLoopProxy<Ui>,
    id: u64,
    url: &str,
    section: Option<&Section>,
    (width, height): (u32, u32),
) -> Result<(Window, WebView)> {
    // Sotto le altre finestre e senza rubare il fuoco: la pagina deve restare sullo
    // schermo (fuori schermo WebKit la ferma), ma l'operatore non la vede.
    let window = WindowBuilder::new()
        .with_title("Playout — pagina web")
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_bottom(true)
        .with_focused(false)
        .with_inner_size(PhysicalSize::new(width, height))
        .build(target)
        .context("apertura della finestra web")?;
    // In pixel, dopo che la finestra ha preso il suo schermo.
    window.set_inner_size(PhysicalSize::new(width, height));
    let loaded = proxy.clone();
    let mut builder = WebViewBuilder::new()
        .with_autoplay(true)
        // Nessuna barra di scorrimento nell'uscita.
        .with_initialization_script(HIDE_SCROLLBARS);
    if let Some(section) = section {
        builder = builder.with_initialization_script(playout_web::section::script(section));
    }
    let webview = builder
        .with_on_page_load_handler(move |event, _| {
            if matches!(event, PageLoadEvent::Finished) {
                let _ = loaded.send_event(Ui::WebLoaded(id));
            }
        })
        .build(&window)
        .context("apertura della pagina")?;
    // Prima l'occlusione, poi la pagina: se WebKit comincia a caricare con il rilevamento
    // ancora attivo può decidere che la finestra (sempre sotto le altre) è coperta e non
    // disegnare più, senza errori. Con il carico del programma succedeva a volte.
    playout_web::prepare_output_webview(&webview);
    webview.load_url(url).context("caricamento della pagina")?;
    Ok((window, webview))
}

/// Pagina caricata: dice al thread del motore su quale finestra catturare.
pub fn web_loaded(slot: &mut Option<WebSlot>, id: u64) {
    let Some(s) = slot.as_mut().filter(|s| s.id == id) else {
        return;
    };
    if let Some(reply) = s.reply.take() {
        let target =
            CaptureTarget::for_webview(&s.window, &s.webview).map_err(|e| format!("{e:#}"));
        let _ = reply.send(target);
    }
}

pub fn close_web(slot: &mut Option<WebSlot>, id: u64) {
    if slot.as_ref().is_some_and(|s| s.id == id) {
        *slot = None;
    }
}

/// Apre pagine web per il motore, sul loop del programma.
pub struct Host {
    proxy: Mutex<EventLoopProxy<Ui>>,
    format: OutputFormat,
    next_id: AtomicU64,
}

impl Host {
    pub fn new(proxy: EventLoopProxy<Ui>, format: OutputFormat) -> Arc<Self> {
        Arc::new(Self {
            proxy: Mutex::new(proxy),
            format,
            next_id: AtomicU64::new(1),
        })
    }
}

impl WebHost for Host {
    fn source(&self, url: &str, section: Option<Section>) -> Result<Box<dyn LiveSource>> {
        if !playout_media::is_web_url(url) {
            bail!("indirizzo non valido: serve http:// o https://");
        }
        if let Some(s) = &section {
            s.check()?;
        }
        if !cfg!(target_os = "macos") {
            bail!("le pagine web non sono ancora supportate su questo sistema");
        }
        let proxy = self.proxy.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Ok(Box::new(WebSource {
            proxy,
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            url: url.to_owned(),
            section,
            format: self.format,
            opened: false,
            capture: None,
        }))
    }
}

struct WebSource {
    proxy: EventLoopProxy<Ui>,
    id: u64,
    url: String,
    section: Option<Section>,
    format: OutputFormat,
    /// Si è chiesto di aprire la finestra: alla fine va chiusa.
    opened: bool,
    capture: Option<Capture>,
}

impl LiveSource for WebSource {
    fn has_audio(&self) -> bool {
        true
    }

    fn start(&mut self, feed: LiveFeed) -> Result<()> {
        let (reply, answer) = mpsc::channel();
        self.opened = true;
        self.proxy
            .send_event(Ui::OpenWeb {
                id: self.id,
                url: self.url.clone(),
                section: self.section.clone(),
                reply,
            })
            .map_err(|_| anyhow!("il programma si sta chiudendo"))?;
        let target = answer
            .recv_timeout(LOAD_TIMEOUT)
            .map_err(|_| anyhow!("la pagina non si carica entro {LOAD_TIMEOUT:?}"))?
            .map_err(|e| anyhow!(e))?;
        let config = CaptureConfig {
            width: self.format.width,
            height: self.format.height,
            fps: self.format.fps,
            audio: true,
        };
        let capture = Capture::start(&target, config, Arc::new(Feed(feed)))
            .context("cattura della pagina (serve il permesso Registrazione schermo)")?;
        self.capture = Some(capture);
        Ok(())
    }
}

impl Drop for WebSource {
    fn drop(&mut self) {
        if let Some(capture) = self.capture.take() {
            let _ = capture.stop();
        }
        if self.opened {
            let _ = self.proxy.send_event(Ui::CloseWeb(self.id));
        }
    }
}

/// I frame catturati vanno al motore così come sono.
struct Feed(LiveFeed);

impl FrameSink for Feed {
    fn on_video(&self, frame: &VideoFrame<'_>) {
        self.0
            .push_bgra(frame.width, frame.height, frame.stride, frame.data);
    }

    fn on_audio(&self, samples: &[f32], channels: u32, rate: u32) {
        self.0.push_audio(samples, channels, rate);
    }
}

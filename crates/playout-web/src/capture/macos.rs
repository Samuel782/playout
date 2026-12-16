//! Cattura con ScreenCaptureKit tramite i binding `objc2` (niente Swift da compilare).

use std::sync::{Arc, mpsc};
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::NSError;
use objc2_screen_capture_kit::{
    SCContentFilter, SCShareableContent, SCStream, SCStreamConfiguration, SCStreamOutput,
    SCStreamOutputType,
};

use super::macos_tap::ProcessTap;
use super::{CaptureConfig, CaptureTarget, FrameSink, VideoFrame};

/// Il tap audio parte quando la pagina comincia a suonare: un processo che non ha mai
/// suonato non ha ancora un oggetto audio da ascoltare, e una pagina può cominciare ore
/// dopo il caricamento (un video dopo il clic su play). Un thread riprova ogni mezzo
/// secondo; il tap vive e muore nel suo thread.
struct LazyTap {
    stop: mpsc::Sender<()>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl LazyTap {
    fn start(pids: Vec<u32>, sink: Arc<dyn FrameSink>) -> Self {
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("web-audio-tap".into())
            .spawn(move || {
                let tap = loop {
                    match ProcessTap::start(&pids, sink.clone()) {
                        Ok(Some(tap)) => break tap,
                        Ok(None) => {}
                        Err(e) => {
                            tracing::warn!("audio della pagina non catturato: {e:#}");
                            return;
                        }
                    }
                    // Un invio o la chiusura del canale fermano l'attesa.
                    if !matches!(
                        stopped.recv_timeout(Duration::from_millis(500)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        return;
                    }
                };
                tracing::info!("audio della pagina catturato");
                let _ = stopped.recv();
                drop(tap);
            })
            .ok();
        Self { stop, thread }
    }
}

impl Drop for LazyTap {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub struct MacCapture {
    video: Retained<SCStream>,
    audio: Option<LazyTap>,
    // Tenuti vivi per tutta la durata della cattura.
    _output: Retained<StreamOutput>,
    _queue: DispatchRetained<DispatchQueue>,
}

// Gli oggetti ScreenCaptureKit si possono usare da qualsiasi thread.
unsafe impl Send for MacCapture {}

struct Ivars {
    sink: Arc<dyn FrameSink>,
}

define_class!(
    // SAFETY: NSObject non ha requisiti per le sottoclassi e non implementiamo Drop.
    #[unsafe(super(NSObject))]
    #[name = "PlayoutStreamOutput"]
    #[ivars = Ivars]
    struct StreamOutput;

    unsafe impl NSObjectProtocol for StreamOutput {}

    unsafe impl SCStreamOutput for StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            _kind: SCStreamOutputType,
        ) {
            // Registriamo solo l'output video.
            video(&*self.ivars().sink, sample);
        }
    }
);

impl StreamOutput {
    fn new(sink: Arc<dyn FrameSink>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Ivars { sink });
        unsafe { msg_send![super(this), init] }
    }
}

fn video(sink: &dyn FrameSink, sample: &CMSampleBuffer) {
    // I frame "idle" (contenuto invariato) non hanno immagine: non li contiamo.
    let Some(pb) = (unsafe { sample.image_buffer() }) else {
        return;
    };
    if unsafe { CVPixelBufferLockBaseAddress(&pb, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return;
    }
    let base = CVPixelBufferGetBaseAddress(&pb);
    if !base.is_null() {
        let stride = CVPixelBufferGetBytesPerRow(&pb);
        let height = CVPixelBufferGetHeight(&pb);
        // SAFETY: il buffer è bloccato in lettura e contiene `stride * height` byte.
        let data = unsafe { std::slice::from_raw_parts(base as *const u8, stride * height) };
        let pts = unsafe { sample.presentation_time_stamp().seconds() };
        sink.on_video(&VideoFrame {
            width: CVPixelBufferGetWidth(&pb) as u32,
            height: height as u32,
            stride,
            data,
            pts: (pts.is_finite() && pts >= 0.0).then(|| Duration::from_secs_f64(pts)),
        });
    }
    unsafe { CVPixelBufferUnlockBaseAddress(&pb, CVPixelBufferLockFlags::ReadOnly) };
}

/// Wrapper per passare oggetti Obj-C tra thread attraverso un canale.
struct SendPtr<T>(T);
unsafe impl<T> Send for SendPtr<T> {}

fn ns_error(e: &NSError) -> String {
    e.localizedDescription().to_string()
}

/// Chiama un'API asincrona con completion `^(NSError *)` e ne aspetta l'esito.
fn wait_completion(
    what: &str,
    call: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>),
) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel::<Option<String>>();
    let done = RcBlock::new(move |error: *mut NSError| {
        let _ = tx.send(unsafe { error.as_ref() }.map(ns_error));
    });
    call(&done);
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(None) => Ok(()),
        Ok(Some(err)) => bail!("{what}: {err}"),
        Err(_) => bail!("{what}: nessuna risposta"),
    }
}

fn shareable_content() -> anyhow::Result<Retained<SCShareableContent>> {
    let (tx, rx) = mpsc::channel::<SendPtr<Result<Retained<SCShareableContent>, String>>>();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let result = unsafe { Retained::retain(content) }.ok_or_else(|| {
                unsafe { error.as_ref() }.map_or_else(|| "errore sconosciuto".into(), ns_error)
            });
            let _ = tx.send(SendPtr(result));
        },
    );
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
            true, false, &handler,
        );
    }
    rx.recv_timeout(Duration::from_secs(10))
        .context("ScreenCaptureKit non ha risposto")?
        .0
        .map_err(|e| anyhow!(e))
        .context(
            "elenco delle finestre non disponibile: concedi il permesso \
             Registrazione schermo all'app che lancia il programma",
        )
}

/// Crea e avvia uno stream che consegna i frame video a `output`.
unsafe fn start_stream(
    filter: &SCContentFilter,
    cfg: &SCStreamConfiguration,
    output: &StreamOutput,
    queue: &DispatchQueue,
) -> anyhow::Result<Retained<SCStream>> {
    unsafe {
        let stream =
            SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), filter, cfg, None);
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(
                ProtocolObject::from_ref(output),
                SCStreamOutputType::Screen,
                Some(queue),
            )
            .map_err(|e| anyhow!("output video: {}", ns_error(&e)))?;
        wait_completion("avvio della cattura", |done| {
            stream.startCaptureWithCompletionHandler(Some(done))
        })?;
        Ok(stream)
    }
}

impl MacCapture {
    pub fn start(
        target: &CaptureTarget,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> anyhow::Result<Self> {
        let content = shareable_content()?;
        let windows = unsafe { content.windows() };
        let window = windows
            .iter()
            .find(|w| unsafe { w.windowID() } == target.window_id)
            .with_context(|| format!("finestra {} non trovata", target.window_id))?;

        let queue = DispatchQueue::new("playout.web.capture", None);
        let output = StreamOutput::new(sink.clone());

        // Video: solo la nostra finestra, anche se coperta o fuori dallo schermo.
        let video = unsafe {
            let filter = SCContentFilter::initWithDesktopIndependentWindow(
                SCContentFilter::alloc(),
                &window,
            );
            let cfg = SCStreamConfiguration::new();
            cfg.setWidth(config.width as usize);
            cfg.setHeight(config.height as usize);
            cfg.setScalesToFit(true);
            cfg.setMinimumFrameInterval(CMTime::new(1, config.fps as i32));
            cfg.setPixelFormat(kCVPixelFormatType_32BGRA);
            cfg.setShowsCursor(false);
            cfg.setQueueDepth(5);
            start_stream(&filter, &cfg, &output, &queue)?
        };

        // Audio: WebKit suona dai suoi processi ausiliari, che ScreenCaptureKit non vede.
        // Lo prendiamo con un process tap di Core Audio.
        let audio = config
            .audio
            .then(|| LazyTap::start(target.audio_pids.clone(), sink));

        tracing::info!(
            window_id = target.window_id,
            "cattura ScreenCaptureKit avviata"
        );
        Ok(Self {
            video,
            audio,
            _output: output,
            _queue: queue,
        })
    }

    pub fn stop(self) -> anyhow::Result<()> {
        drop(self.audio);
        wait_completion("arresto della cattura", |done| unsafe {
            self.video.stopCaptureWithCompletionHandler(Some(done))
        })
    }
}

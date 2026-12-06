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

pub struct MacCapture {
    video: Retained<SCStream>,
    audio: Option<ProcessTap>,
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
            kind: SCStreamOutputType,
        ) {
            let sink = &*self.ivars().sink;
            if kind == SCStreamOutputType::Screen {
                video(sink, sample);
            }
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

fn shareable_content() -> anyhow::Result<Retained<SCShareableContent>> {
    let (tx, rx) = mpsc::channel::<SendPtr<Result<Retained<SCShareableContent>, String>>>();
    let handler = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let result = match unsafe { Retained::retain(content) } {
                Some(c) => Ok(c),
                None => Err(unsafe { error.as_ref() }.map_or_else(
                    || "errore sconosciuto".into(),
                    |e| e.localizedDescription().to_string(),
                )),
            };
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

fn ns_error(e: &NSError) -> String {
    e.localizedDescription().to_string()
}

/// Crea e avvia uno stream con gli output richiesti.
unsafe fn start_stream(
    filter: &SCContentFilter,
    cfg: &SCStreamConfiguration,
    output: &StreamOutput,
    queue: &DispatchQueue,
    kinds: &[SCStreamOutputType],
) -> anyhow::Result<Retained<SCStream>> {
    unsafe {
        let stream =
            SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), filter, cfg, None);
        let proto = ProtocolObject::from_ref(output);
        for &kind in kinds {
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(proto, kind, Some(queue))
                .map_err(|e| anyhow!("output {kind:?}: {}", ns_error(&e)))?;
        }
        let (tx, rx) = mpsc::channel::<Option<String>>();
        let done = RcBlock::new(move |error: *mut NSError| {
            let _ = tx.send(error.as_ref().map(ns_error));
        });
        stream.startCaptureWithCompletionHandler(Some(&done));
        if let Some(err) = rx
            .recv_timeout(Duration::from_secs(10))
            .context("avvio senza risposta")?
        {
            bail!("avvio della cattura: {err}");
        }
        Ok(stream)
    }
}

fn stop_stream(stream: &SCStream) -> anyhow::Result<()> {
    let (tx, rx) = mpsc::channel::<Option<String>>();
    let done = RcBlock::new(move |error: *mut NSError| {
        let _ = tx.send(unsafe { error.as_ref() }.map(ns_error));
    });
    unsafe { stream.stopCaptureWithCompletionHandler(Some(&done)) };
    match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Some(err)) => bail!("arresto della cattura: {err}"),
        _ => Ok(()),
    }
}

impl MacCapture {
    pub fn start(
        target: &CaptureTarget,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> anyhow::Result<Self> {
        let CaptureTarget::TitledWindow {
            pid,
            title,
            audio_pids,
        } = target
        else {
            bail!("su macOS la finestra si indica con pid e titolo");
        };

        let content = shareable_content()?;
        let windows = unsafe { content.windows() };
        let window = windows
            .iter()
            .find(|w| unsafe {
                w.title().is_some_and(|t| t.to_string() == *title)
                    && w.owningApplication()
                        .is_some_and(|a| a.processID() as u32 == *pid)
            })
            .with_context(|| format!("finestra \"{title}\" del processo {pid} non trovata"))?;

        let queue = DispatchQueue::new("playout.web.capture", None);
        let output = StreamOutput::new(sink);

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
            start_stream(
                &filter,
                &cfg,
                &output,
                &queue,
                &[SCStreamOutputType::Screen],
            )?
        };

        // Audio: WebKit suona dai suoi processi ausiliari, che ScreenCaptureKit non vede.
        // Lo prendiamo con un process tap di Core Audio.
        let audio = if config.audio {
            let mut pids = audio_pids.clone();
            pids.push(*pid);
            let tap = ProcessTap::start(&pids, output.ivars().sink.clone())?;
            if tap.is_none() {
                tracing::warn!("nessun processo della webview sta suonando: audio non catturato");
            }
            tap
        } else {
            None
        };

        tracing::info!(title, pid, "cattura ScreenCaptureKit avviata");
        Ok(Self {
            video,
            audio,
            _output: output,
            _queue: queue,
        })
    }

    pub fn stop(self) -> anyhow::Result<()> {
        drop(self.audio);
        stop_stream(&self.video)
    }
}

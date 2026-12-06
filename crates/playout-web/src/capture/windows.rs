//! Cattura con Windows.Graphics.Capture (crate `windows-capture`). Solo video per ora:
//! l'audio di WebView2 arriverà con il loopback WASAPI per processo
//! (`PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE`, Windows 10 2004+), che include
//! i processi figli `msedgewebview2.exe`.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail};
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

use super::{CaptureConfig, CaptureTarget, FrameSink, VideoFrame};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

pub struct WinCapture {
    control: CaptureControl<Handler, BoxError>,
}

struct Handler {
    sink: Arc<dyn FrameSink>,
}

impl GraphicsCaptureApiHandler for Handler {
    type Flags = Arc<dyn FrameSink>;
    type Error = BoxError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self { sink: ctx.flags })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let pts = frame
            .timestamp()
            .ok()
            .map(|t| Duration::from_nanos(t.Duration as u64 * 100));
        let mut buffer = frame.buffer()?;
        let (width, height, stride) = (buffer.width(), buffer.height(), buffer.row_pitch());
        let data = buffer.as_raw_buffer();
        self.sink.on_video(&VideoFrame {
            width,
            height,
            stride: stride as usize,
            data,
            pts,
        });
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        tracing::warn!("la finestra catturata è stata chiusa");
        Ok(())
    }
}

impl WinCapture {
    pub fn start(
        target: &CaptureTarget,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> anyhow::Result<Self> {
        let CaptureTarget::RawHandle(hwnd) = *target else {
            bail!("su Windows la finestra si indica con il suo HWND");
        };
        if config.audio {
            tracing::warn!("audio delle pagine non ancora catturato su Windows");
        }
        let window = Window::from_raw_hwnd(hwnd as *mut std::ffi::c_void);
        let settings = Settings::new(
            window,
            CursorCaptureSettings::WithoutCursor,
            DrawBorderSettings::WithoutBorder,
            SecondaryWindowSettings::Default,
            MinimumUpdateIntervalSettings::Custom(Duration::from_secs(1) / config.fps.max(1)),
            DirtyRegionSettings::Default,
            ColorFormat::Bgra8,
            sink,
        );
        let control = Handler::start_free_threaded(settings)
            .map_err(|e| anyhow!("avvio di Windows.Graphics.Capture: {e}"))?;
        tracing::info!(hwnd, "cattura Windows.Graphics.Capture avviata");
        Ok(Self { control })
    }

    pub fn stop(self) -> anyhow::Result<()> {
        self.control
            .stop()
            .map_err(|e| anyhow!("arresto della cattura: {e}"))
    }
}

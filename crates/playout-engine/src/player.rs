//! Pipeline di una clip: decodifica, scala al formato di uscita e manda i frame
//! all'uscita con `intersink`.
//!
//! ```text
//! uridecodebin3 ─ video ─ videoconvertscale (letterbox) ─ caps ─ [imagefreeze] ─ intersink
//!               └ audio ─ audioconvert ─ audioresample ─ caps ─ volume ─ intersink (-audio)
//! ```
//!
//! Flussi in più (secondo audio, sottotitoli) finiscono in un `fakesink`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use gst::prelude::*;
use gstreamer as gst;
use playout_core::config::OutputFormat;
use playout_core::slides::Slides;

use crate::bus;
use crate::deck::Deck;
use crate::live::{Live, LiveSource};
use crate::output::{AUDIO_CAPS, audio_producer, raw_caps};

const IMAGE_EXT: &[&str] = &["png", "jpg", "jpeg", "webp", "tif", "tiff", "bmp", "gif"];
const PREROLL_TIMEOUT: Duration = Duration::from_secs(10);

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Parte della clip da mandare in onda. I tempi sono dall'inizio del file.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Segment {
    pub start: Duration,
    /// Fine; `None` = fino alla fine del file.
    pub end: Option<Duration>,
    /// A fine segmento riparte da `start`, senza buchi.
    pub looping: bool,
}

impl Segment {
    fn is_whole(&self) -> bool {
        *self == Self::default()
    }
}

/// Messaggi dal bus del player verso il canale.
pub(crate) enum PlayerMsg {
    Eos,
    Error(String),
    /// Una pagina (da 0) di un deck non si disegna.
    PageError(usize, String),
}

/// Il nome della pipeline è anche il nome del producer di `intersink`.
pub(crate) struct Player {
    pub(crate) id: u64,
    pub(crate) path: PathBuf,
    timing: Timing,
    /// Solo per le slide.
    deck: Option<Deck>,
    /// Solo per le sorgenti live (pagine web).
    live: Option<Live>,
}

/// Posizione e durata di un player, interrogabili senza tenere il lock del canale.
/// Sono relative al segmento: la posizione parte da 0 all'inizio di `start`.
#[derive(Clone)]
pub(crate) struct Timing {
    pipeline: gst::Pipeline,
    is_image: bool,
    segment: Segment,
}

impl Timing {
    pub(crate) fn position(&self) -> Option<Duration> {
        self.pipeline
            .query_position::<gst::ClockTime>()
            .map(|p| Duration::from(p).saturating_sub(self.segment.start))
    }

    pub(crate) fn duration(&self) -> Option<Duration> {
        if self.is_image {
            return None;
        }
        let end = match self.segment.end {
            Some(end) => end,
            None => self
                .pipeline
                .query_duration::<gst::ClockTime>()
                .map(Duration::from)?,
        };
        Some(end.saturating_sub(self.segment.start))
    }
}

impl Player {
    /// Crea la pipeline e la porta in pausa sul primo frame del segmento. `on_msg` riceve
    /// EOS ed errori da un thread dedicato. Le immagini ignorano il segmento.
    pub(crate) fn open(
        path: &Path,
        format: OutputFormat,
        volume: f64,
        segment: Segment,
        on_msg: impl Fn(u64, PlayerMsg) + Send + 'static,
    ) -> Result<Self> {
        let path = path
            .canonicalize()
            .with_context(|| format!("file non trovato: {}", path.display()))?;
        let uri = gst::glib::filename_to_uri(&path, None).context("percorso non valido")?;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        if ext.as_deref() == Some("pdf") {
            bail!("un PDF si prepara come slide");
        }
        let is_image = ext.is_some_and(|e| IMAGE_EXT.contains(&e.as_str()));

        let segment = if is_image {
            Segment::default()
        } else {
            segment
        };
        if segment.end.is_some_and(|end| end <= segment.start) {
            bail!("la fine della clip deve venire dopo l'inizio");
        }

        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let producer = format!("playout-clip-{id}");

        let freeze = if is_image {
            format!("imagefreeze ! video/x-raw,framerate={}/1 ! ", format.fps)
        } else {
            String::new()
        };
        let video = branch(&format!(
            "videoconvertscale add-borders=true n-threads=0 ! {caps} ! {freeze}\
             intersink name=out sync=true producer-name={producer}",
            caps = raw_caps(format),
        ))?;
        // Il ramo audio si crea solo se la clip ha l'audio: un sink senza dati bloccherebbe
        // il preroll (immagini, video muti).
        let audio = format!(
            "audioconvert ! audioresample ! {AUDIO_CAPS} ! volume name=volume volume={volume} \
             ! intersink name=out sync=true producer-name={audio}",
            audio = audio_producer(&producer),
            volume = volume.clamp(0.0, 10.0),
        );

        let decode = gst::ElementFactory::make("uridecodebin3")
            .property("uri", uri.as_str())
            .build()
            .context("uridecodebin3 non disponibile")?;

        let pipeline = gst::Pipeline::with_name(&producer);
        // Stesso orologio dell'uscita: i tempi si convertono con i soli base time.
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        pipeline.add_many([&decode, video.upcast_ref()])?;

        let video_sink = video
            .static_pad("sink")
            .context("ramo video senza ingresso")?;
        let pipeline_weak = pipeline.downgrade();
        decode.connect_pad_added(move |_, pad| {
            let name = pad.name();
            let Some(pipeline) = pipeline_weak.upgrade() else {
                return;
            };
            let result = if name.starts_with("video") && !video_sink.is_linked() {
                pad.link(&video_sink)
                    .map(|_| ())
                    .map_err(anyhow::Error::from)
            } else if name.starts_with("audio") && pipeline.by_name("volume").is_none() {
                attach(&pipeline, pad, &audio)
            } else {
                // Flussi in più: scartati, ma in tempo reale per non bloccare.
                attach(&pipeline, pad, "fakesink sync=true")
            };
            if let Err(e) = result {
                tracing::warn!(pad = %name, "collegamento fallito: {e:#}");
            }
        });

        let looping = pipeline.downgrade();
        bus::spawn(
            format!("player-{id}-bus"),
            &pipeline,
            move |msg| match msg.view() {
                gst::MessageView::Eos(_) => on_msg(id, PlayerMsg::Eos),
                // Loop: si riparte senza flush, così l'uscita non vede buchi.
                gst::MessageView::SegmentDone(_) => {
                    if let Some(p) = looping.upgrade()
                        && let Err(e) = seek_segment(&p, segment, Duration::ZERO, false)
                    {
                        on_msg(id, PlayerMsg::Error(format!("loop: {e:#}")));
                    }
                }
                gst::MessageView::Error(e) => {
                    on_msg(id, PlayerMsg::Error(bus::text(&e.error(), e.debug())))
                }
                _ => {}
            },
        )?;

        let player = Self {
            id,
            path,
            timing: Timing {
                pipeline,
                is_image,
                segment,
            },
            deck: None,
            live: None,
        };
        player.preroll()?;
        if !segment.is_whole() {
            seek_segment(player.pipeline(), segment, Duration::ZERO, true)?;
            player.preroll()?;
        }
        Ok(player)
    }

    /// Come [`Player::open`], per un deck di slide: in pausa sulla prima pagina.
    pub(crate) fn open_deck(
        path: &Path,
        slides: Box<dyn Slides>,
        format: OutputFormat,
        on_msg: impl Fn(u64, PlayerMsg) + Clone + Send + 'static,
    ) -> Result<Self> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let producer = format!("playout-clip-{id}");
        let on_page = on_msg.clone();
        let (deck, pipeline) = Deck::open(&producer, slides, format, move |page, message| {
            on_page(id, PlayerMsg::PageError(page, message))
        })?;
        bus::spawn(format!("player-{id}-bus"), &pipeline, move |msg| {
            if let gst::MessageView::Error(e) = msg.view() {
                on_msg(id, PlayerMsg::Error(bus::text(&e.error(), e.debug())))
            }
        })?;
        let player = Self {
            id,
            path: path.to_path_buf(),
            timing: Timing {
                pipeline,
                is_image: true,
                segment: Segment::default(),
            },
            deck: Some(deck),
            live: None,
        };
        player.preroll()?;
        Ok(player)
    }

    /// Come [`Player::open`], per una sorgente live. `label` (un indirizzo) sta al posto
    /// del percorso, per eventi e stato. Una pipeline live non fa preroll: resta in pausa
    /// con la sorgente già avviata, e parte al take.
    pub(crate) fn open_live(
        label: &Path,
        source: Box<dyn LiveSource>,
        format: OutputFormat,
        on_msg: impl Fn(u64, PlayerMsg) + Send + 'static,
    ) -> Result<Self> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let producer = format!("playout-clip-{id}");
        let (live, pipeline) = Live::open(&producer, source, format)?;
        bus::spawn(format!("player-{id}-bus"), &pipeline, move |msg| {
            if let gst::MessageView::Error(e) = msg.view() {
                on_msg(id, PlayerMsg::Error(bus::text(&e.error(), e.debug())))
            }
        })?;
        Ok(Self {
            id,
            path: label.to_path_buf(),
            timing: Timing {
                pipeline,
                is_image: true,
                segment: Segment::default(),
            },
            deck: None,
            live: Some(live),
        })
    }

    /// Ha una timeline: si può mettere in pausa e saltare a un punto. I deck e le sorgenti
    /// live no.
    pub(crate) fn has_timeline(&self) -> bool {
        self.deck.is_none() && self.live.is_none()
    }

    pub(crate) fn deck(&self) -> Option<&Deck> {
        self.deck.as_ref()
    }

    fn preroll(&self) -> Result<()> {
        self.pipeline()
            .set_state(gst::State::Paused)
            .context("la clip non si apre")?;
        let (res, _, _) = self
            .pipeline()
            .state(gst::ClockTime::try_from(PREROLL_TIMEOUT)?);
        match res {
            Ok(gst::StateChangeSuccess::Success | gst::StateChangeSuccess::NoPreroll) => Ok(()),
            Ok(gst::StateChangeSuccess::Async) => bail!("la clip non è pronta dopo 10 s"),
            Err(_) => bail!("la clip non si apre (formato non supportato?)"),
        }
    }

    pub(crate) fn pipeline(&self) -> &gst::Pipeline {
        &self.timing.pipeline
    }

    pub(crate) fn timing(&self) -> &Timing {
        &self.timing
    }

    pub(crate) fn play(&self) -> Result<()> {
        self.pipeline().set_state(gst::State::Playing)?;
        Ok(())
    }

    pub(crate) fn pause(&self) -> Result<()> {
        self.pipeline().set_state(gst::State::Paused)?;
        Ok(())
    }

    /// Volume della clip (1.0 = invariato). Senza audio non fa niente.
    pub(crate) fn set_volume(&self, volume: f64) {
        if let Some(v) = self.pipeline().by_name("volume") {
            v.set_property("volume", volume.clamp(0.0, 10.0));
        }
    }

    /// Salta a `position` dall'inizio del segmento; fine e loop restano.
    pub(crate) fn seek(&self, position: Duration) -> Result<()> {
        seek_segment(self.pipeline(), self.timing.segment, position, true)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        bus::stop(self.pipeline());
    }
}

/// Seek dentro il segmento, a `offset` dal suo inizio. Con il loop il seek è di tipo
/// SEGMENT: alla fine arriva `SegmentDone` invece di EOS.
fn seek_segment(
    pipeline: &gst::Pipeline,
    segment: Segment,
    offset: Duration,
    flush: bool,
) -> Result<()> {
    let mut flags = gst::SeekFlags::ACCURATE;
    if flush {
        flags |= gst::SeekFlags::FLUSH;
    }
    if segment.looping {
        flags |= gst::SeekFlags::SEGMENT;
    }
    let start = gst::ClockTime::try_from(segment.start + offset)?;
    let (stop_type, stop) = match segment.end {
        Some(end) => (gst::SeekType::Set, Some(gst::ClockTime::try_from(end)?)),
        None => (gst::SeekType::None, gst::ClockTime::NONE),
    };
    pipeline
        .seek(1.0, flags, gst::SeekType::Set, Some(start), stop_type, stop)
        .context("seek non riuscito")?;
    Ok(())
}

/// Crea un bin da una descrizione, con l'ingresso libero come pad `sink`.
fn branch(description: &str) -> Result<gst::Bin> {
    let bin = gst::parse::bin_from_description(description, true)
        .with_context(|| format!("ramo non valido: {description}"))?;
    if let Some(out) = bin.by_name("out") {
        no_eos(&out);
    }
    Ok(bin)
}

/// Niente EOS verso l'uscita: alla fine della clip decide il canale (hold o nero).
pub(crate) fn no_eos(intersink: &gst::Element) {
    intersink.set_property("event-types", gst::Array::new(Vec::<i32>::new()));
}

/// Aggiunge un ramo alla pipeline già avviata e ci collega `pad`.
fn attach(pipeline: &gst::Pipeline, pad: &gst::Pad, description: &str) -> Result<()> {
    let bin = branch(description)?;
    pipeline.add(&bin)?;
    bin.sync_state_with_parent()?;
    pad.link(&bin.static_pad("sink").context("ramo senza ingresso")?)?;
    Ok(())
}

//! Ingest dei media: copia nella cartella del progetto, lettura delle info (Discoverer di
//! GStreamer), miniatura e preflight.
//!
//! La miniatura decodifica davvero un frame: se non riesce, il media è in errore anche
//! quando le info sembrano buone.

pub mod pdf;

use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use gstreamer as gst;
use gstreamer_pbutils as pbutils;
use gstreamer_pbutils::prelude::*;
use playout_core::Project;
use playout_core::config::OutputFormat;
use playout_core::preflight::{self, AudioInfo, MediaInfo, MediaKind, Preflight, VideoInfo};
use playout_core::project::{self, Id, MEDIA_DIR, Media};

/// Larghezza delle miniature.
pub const THUMB_WIDTH: u32 = 320;
/// Tempo massimo per leggere un file o fare la miniatura.
const TIMEOUT: gst::ClockTime = gst::ClockTime::from_seconds(15);

/// Copia `source` nel progetto in `dir`, lo analizza e lo aggiunge alla libreria.
/// Se lo stesso file c'è già, restituisce quello senza copiarlo di nuovo.
pub fn ingest(dir: &Path, project: &mut Project, source: &Path) -> Result<Id> {
    let source = &std::path::absolute(source)?;
    let label = source.display().to_string();
    add(dir, project, source, source, label, |from, to| {
        std::fs::copy(from, to)
            .map(drop)
            .with_context(|| format!("copia di {}", from.display()))
    })
}

/// Come [`ingest`], per un file già caricato in `tmp` (sullo stesso disco del progetto, es.
/// un upload): lo sposta in `media/` con il nome `name`. `tmp` sparisce in ogni caso.
pub fn ingest_upload(dir: &Path, project: &mut Project, tmp: &Path, name: &str) -> Result<Id> {
    let label = format!("upload: {name}");
    let result = add(dir, project, tmp, Path::new(name), label, |from, to| {
        std::fs::rename(from, to).context("spostamento dell'upload")
    });
    let _ = std::fs::remove_file(tmp);
    result
}

/// `http://` o `https://`: un indirizzo, non un file.
pub fn is_web_url(s: &str) -> bool {
    let s = s.trim().to_ascii_lowercase();
    s.starts_with("http://") || s.starts_with("https://")
}

/// Aggiunge una pagina web alla libreria: nessun file, solo l'indirizzo. Se c'è già lo
/// stesso indirizzo, restituisce quello.
pub fn add_web(project: &mut Project, url: &str) -> Result<Id> {
    let url = url.trim();
    if !is_web_url(url) || url.contains(' ') {
        bail!("indirizzo non valido: serve http:// o https://");
    }
    if let Some(m) = project.media.iter().find(|m| m.url() == Some(url)) {
        return Ok(m.id.clone());
    }
    let media = Media {
        id: project.new_id(),
        file: String::new(),
        source: url.to_owned(),
        size: 0,
        info: Some(MediaInfo {
            kind: MediaKind::Web,
            container: None,
            duration_ms: None,
            pages: None,
            video: None,
            audio: None,
        }),
        preflight: Preflight::default(),
    };
    let id = media.id.clone();
    project.media.push(media);
    Ok(id)
}

/// Mette `source` in `media/` con un nome libero preso da `name` (con `place`: copia o
/// sposta), lo analizza e lo aggiunge alla libreria. Se c'è già, restituisce quello.
fn add(
    dir: &Path,
    project: &mut Project,
    source: &Path,
    name: &Path,
    label: String,
    place: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<Id> {
    let size = std::fs::metadata(source)
        .with_context(|| format!("lettura di {}", source.display()))?
        .len();
    for m in project.media.iter().filter(|m| m.url().is_none()) {
        if m.size == size && same_content(source, &project::media_path(dir, m), size) {
            return Ok(m.id.clone());
        }
    }
    let file = free_name(&dir.join(MEDIA_DIR), name)?;
    let dest = dir.join(MEDIA_DIR).join(&file);
    // Prima su un nome provvisorio: un file a metà non sembra mai un media buono.
    let part = dest.with_extension("part");
    place(source, &part)?;
    std::fs::rename(&part, &dest)?;

    let mut media = Media {
        id: project.new_id(),
        file,
        source: label,
        size,
        info: None,
        preflight: Preflight::default(),
    };
    analyze(dir, &mut media, &project.format);
    let id = media.id.clone();
    project.media.push(media);
    Ok(id)
}

/// Rilegge il media e rifà miniatura e preflight.
pub fn analyze(dir: &Path, media: &mut Media, format: &OutputFormat) {
    // Una pagina web non ha file da rileggere.
    if media.url().is_some() {
        return;
    }
    let path = project::media_path(dir, media);
    let thumb = project::thumb_path(dir, &media.id);
    let pages = project::pages_dir(dir, &media.id);
    // Una miniatura vecchia non deve far credere che il file si decodifichi ancora.
    project::remove_thumbs(dir, &media.id);
    media.info = None;
    media.preflight = Preflight::default();
    if pdf::is_pdf(&path) {
        pdf::analyze(&path, &thumb, &pages, format, media);
        return;
    }
    let info = match probe(&path) {
        Ok(info) => info,
        Err(e) => {
            media.preflight.error(format!("non si legge: {e:#}"));
            return;
        }
    };
    media.preflight = preflight::check(&info, format);
    if info.video.is_some()
        && let Err(e) = thumbnail(&path, &info, &thumb)
    {
        media.preflight.error(format!("non si decodifica: {e:#}"));
    }
    media.info = Some(info);
}

/// Riverifica tutta la libreria (es. dopo un cambio di formato). Un media già letto e
/// decodificato, con il file uguale, ripassa solo le regole; gli altri si rileggono.
pub fn recheck(dir: &Path, project: &mut Project) {
    let format = project.format;
    for m in &mut project.media {
        if m.url().is_some() {
            continue;
        }
        let unchanged = std::fs::metadata(project::media_path(dir, m))
            .is_ok_and(|f| f.len() == m.size)
            && project::thumb_path(dir, &m.id).is_file();
        match &m.info {
            // Gli avvisi di un PDF nascono dal disegno delle pagine: si rileggono.
            Some(info) if unchanged && info.kind != MediaKind::Pdf => {
                m.preflight = preflight::check(info, &format)
            }
            _ => analyze(dir, m, &format),
        }
    }
}

/// Legge codec, dimensioni, frame rate, durata e audio.
pub fn probe(path: &Path) -> Result<MediaInfo> {
    gst::init()?;
    let uri = uri(path)?;
    let discoverer = pbutils::Discoverer::new(TIMEOUT)?;
    let info = discoverer.discover_uri(&uri)?;
    if info.result() != pbutils::DiscovererResult::Ok {
        let missing = info.missing_elements_installer_details();
        bail!("{:?} {}", info.result(), missing.join(", "));
    }
    let video = info.video_streams().into_iter().next();
    let kind = match &video {
        Some(v) if v.is_image() => MediaKind::Image,
        _ => MediaKind::Video,
    };
    let duration_ms = info
        .duration()
        .map(|d| d.mseconds())
        .filter(|_| kind == MediaKind::Video);
    Ok(MediaInfo {
        kind,
        container: info
            .container_streams()
            .first()
            .and_then(|s| describe(s.upcast_ref())),
        duration_ms,
        pages: None,
        video: video.map(|v| {
            let fps = v.framerate();
            VideoInfo {
                codec: describe(v.upcast_ref()).unwrap_or_default(),
                width: v.width(),
                height: v.height(),
                fps_num: fps.numer().max(0) as u32,
                fps_den: fps.denom().max(0) as u32,
                interlaced: v.is_interlaced(),
            }
        }),
        audio: info.audio_streams().first().map(|a| AudioInfo {
            codec: describe(a.upcast_ref()).unwrap_or_default(),
            channels: a.channels(),
            rate: a.sample_rate(),
        }),
    })
}

fn uri(path: &Path) -> Result<gst::glib::GString> {
    let path = std::path::absolute(path)?;
    gst::glib::filename_to_uri(&path, None).context("percorso non valido")
}

fn describe(stream: &pbutils::DiscovererStreamInfo) -> Option<String> {
    let caps = stream.caps()?;
    Some(pbutils::pb_utils_get_codec_description(&caps).to_string())
}

/// Miniatura JPEG larga [`THUMB_WIDTH`], presa al 10% della durata (le immagini intere).
pub fn thumbnail(path: &Path, info: &MediaInfo, out: &Path) -> Result<()> {
    gst::init()?;
    let video = info.video.as_ref().context("nessuna traccia video")?;
    let height = thumb_height(video.width, video.height);
    let sink = gst::parse::bin_from_description(
        &format!(
            "videoconvert ! videoscale \
             ! video/x-raw,width={THUMB_WIDTH},height={height},pixel-aspect-ratio=1/1 \
             ! jpegenc ! fakesink name=jpeg"
        ),
        true,
    )?;
    let playbin = gst::ElementFactory::make("playbin")
        .property("uri", uri(path)?)
        .property("video-sink", &sink)
        .property("audio-sink", gst::ElementFactory::make("fakesink").build()?)
        .build()?;
    let result = (|| {
        playbin.set_state(gst::State::Paused)?;
        wait_preroll(&playbin)?;
        if let Some(ms) = info.duration_ms {
            playbin.seek_simple(
                gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE,
                gst::ClockTime::from_mseconds(ms / 10),
            )?;
            wait_preroll(&playbin)?;
        }
        save_last_sample(&sink.by_name("jpeg").context("fakesink")?, out)
    })();
    let _ = playbin.set_state(gst::State::Null);
    result
}

/// Altezza di una miniatura con le proporzioni `width`×`height`: pari, per il JPEG.
fn thumb_height(width: u32, height: u32) -> u32 {
    (THUMB_WIDTH * height / width.max(1)).max(2) & !1
}

/// Scrive in `out` l'ultimo frame arrivato a un `fakesink`.
fn save_last_sample(sink: &gst::Element, out: &Path) -> Result<()> {
    let sample = sink
        .property::<Option<gst::Sample>>("last-sample")
        .context("nessun frame")?;
    let map = sample.buffer().context("frame vuoto")?.map_readable()?;
    std::fs::write(out, map.as_slice()).with_context(|| format!("scrittura di {}", out.display()))
}

/// Aspetta che la pipeline in pausa abbia un frame pronto.
fn wait_preroll(pipeline: &gst::Element) -> Result<()> {
    wait_for(pipeline, gst::MessageType::AsyncDone)
}

/// Aspetta il messaggio `done` sul bus, o il primo errore.
fn wait_for(pipeline: &gst::Element, done: gst::MessageType) -> Result<()> {
    let bus = pipeline.bus().context("bus")?;
    let msg = bus
        .timed_pop_filtered(TIMEOUT, &[done, gst::MessageType::Error])
        .context("tempo scaduto")?;
    match msg.view() {
        gst::MessageView::Error(e) => Err(anyhow!("{}", e.error())),
        _ => Ok(()),
    }
}

/// Nome libero in `media_dir` per il file `source`: quello originale, o con `-2`, `-3`… prima dell'estensione.
fn free_name(media_dir: &Path, source: &Path) -> Result<String> {
    let name = source.file_name().context("il percorso non è un file")?;
    let stem = source.file_stem().unwrap_or(name).to_string_lossy();
    let ext = source
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()));
    let ext = ext.as_deref().unwrap_or("");
    (1..)
        .map(|n| match n {
            1 => name.to_string_lossy().into_owned(),
            n => format!("{stem}-{n}{ext}"),
        })
        .find(|n| !media_dir.join(n).exists())
        .context("nessun nome libero")
}

/// Stessi primi `size` byte? I due file hanno già la stessa dimensione.
fn same_content(a: &Path, b: &Path, size: u64) -> bool {
    const CHUNK: usize = 1 << 20;
    let compare = || -> std::io::Result<bool> {
        let (mut a, mut b) = (File::open(a)?, File::open(b)?);
        let (mut ba, mut bb) = (vec![0u8; CHUNK], vec![0u8; CHUNK]);
        let mut left = size;
        while left > 0 {
            let n = left.min(CHUNK as u64) as usize;
            a.read_exact(&mut ba[..n])?;
            b.read_exact(&mut bb[..n])?;
            if ba[..n] != bb[..n] {
                return Ok(false);
            }
            left -= n as u64;
        }
        Ok(true)
    };
    compare().unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nomi_liberi() {
        let dir = std::env::temp_dir().join(format!("playout-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = Path::new("/x/clip.mp4");
        assert_eq!(free_name(&dir, src).unwrap(), "clip.mp4");
        std::fs::write(dir.join("clip.mp4"), "a").unwrap();
        std::fs::write(dir.join("clip-2.mp4"), "b").unwrap();
        assert_eq!(free_name(&dir, src).unwrap(), "clip-3.mp4");
        assert_eq!(free_name(&dir, Path::new("/x/LEGGIMI")).unwrap(), "LEGGIMI");
        assert!(same_content(
            &dir.join("clip.mp4"),
            &dir.join("clip.mp4"),
            1
        ));
        assert!(!same_content(
            &dir.join("clip.mp4"),
            &dir.join("clip-2.mp4"),
            1
        ));
        assert!(!same_content(&dir.join("clip.mp4"), &dir.join("manca"), 1));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

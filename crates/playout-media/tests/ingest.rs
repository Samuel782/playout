//! Ingest di file veri generati con GStreamer: copia, info, miniatura e preflight.

use std::path::{Path, PathBuf};

use gstreamer as gst;
use gstreamer::prelude::*;
use playout_core::Project;
use playout_core::config::OutputFormat;
use playout_core::preflight::{Level, MediaKind};
use playout_core::project::{self, MEDIA_DIR};
use playout_core::slides::Slides;
use playout_media::pdf::PdfDeck;

fn render(description: &str, out: &Path) {
    gst::init().unwrap();
    // Il percorso va come proprietà: nel testo della pipeline le `\` di Windows sono escape.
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

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("playout-media-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn is_jpeg(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|b| b.starts_with(&[0xff, 0xd8]))
}

#[test]
fn ingest_e_preflight() {
    let src = temp("src");
    let clip = src.join("clip.avi");
    // 640x360 a 25 fps, audio mono: due avvisi su un'uscita 1080p50.
    render(
        "audiotestsrc num-buffers=50 samplesperbuffer=960 \
         ! audio/x-raw,format=S16LE,rate=48000,channels=1 ! mux. \
         videotestsrc num-buffers=50 ! video/x-raw,width=640,height=360,framerate=25/1 \
         ! jpegenc ! avimux name=mux",
        &clip,
    );
    let image = src.join("slide.png");
    render(
        "videotestsrc num-buffers=1 ! video/x-raw,width=1920,height=1080 ! pngenc",
        &image,
    );
    let broken = src.join("rotto.mp4");
    std::fs::write(&broken, vec![7u8; 4096]).unwrap();

    let dir = temp("proj").join("evento.playout");
    let format = OutputFormat {
        width: 1920,
        height: 1080,
        fps: 50,
    };
    let mut p = Project::create(&dir, "Prova", format).unwrap();

    let id = playout_media::ingest(&dir, &mut p, &clip).unwrap();
    let m = p.media(&id).unwrap();
    assert_eq!(m.file, "clip.avi");
    assert!(project::media_path(&dir, m).is_file());
    let info = m.info.as_ref().expect("info");
    assert_eq!(info.kind, MediaKind::Video);
    let d = info.duration_ms.unwrap();
    assert!((1900..=2100).contains(&d), "durata {d}");
    let v = info.video.as_ref().unwrap();
    assert_eq!(
        (v.width, v.height, v.fps_label().as_str()),
        (640, 360, "25")
    );
    assert_eq!(info.audio.as_ref().unwrap().channels, 1);
    assert_eq!(m.preflight.status(), Level::Warning, "{:?}", m.preflight);
    assert_eq!(m.preflight.0.len(), 2, "{:?}", m.preflight);
    assert!(is_jpeg(&project::thumb_path(&dir, &id)));

    // Lo stesso file non si copia due volte.
    assert_eq!(playout_media::ingest(&dir, &mut p, &clip).unwrap(), id);
    assert_eq!(p.media.len(), 1);

    let id = playout_media::ingest(&dir, &mut p, &image).unwrap();
    let m = p.media(&id).unwrap();
    assert_eq!(m.info.as_ref().unwrap().kind, MediaKind::Image);
    assert_eq!(m.preflight.status(), Level::Ok, "{:?}", m.preflight);
    assert!(is_jpeg(&project::thumb_path(&dir, &id)));

    let broken_id = playout_media::ingest(&dir, &mut p, &broken).unwrap();
    let m = p.media(&broken_id).unwrap();
    assert_eq!(m.preflight.status(), Level::Error);
    assert!(m.info.is_none());

    // Conta il contenuto, non il nome.
    let other = temp("src2").join("clip.avi");
    std::fs::copy(&broken, &other).unwrap();
    assert_eq!(
        playout_media::ingest(&dir, &mut p, &other).unwrap(),
        broken_id
    );
    assert_eq!(p.media.len(), 3);
    // Un file diverso con lo stesso nome prende un suffisso.
    std::fs::write(&other, vec![8u8; 10]).unwrap();
    let id = playout_media::ingest(&dir, &mut p, &other).unwrap();
    assert_eq!(p.media(&id).unwrap().file, "clip-2.avi");

    // Cambio di formato: solo le regole, la clip a 640x360p25 diventa giusta (resta mono).
    p.format = OutputFormat {
        width: 640,
        height: 360,
        fps: 25,
    };
    playout_media::recheck(&dir, &mut p);
    let clip = &p.media[0];
    assert_eq!(clip.preflight.0.len(), 1, "{:?}", clip.preflight);
    assert_eq!(p.count_status(Level::Error), 2);

    p.save(&dir).unwrap();
    assert_eq!(Project::load(&dir).unwrap(), p);
    assert_eq!(std::fs::read_dir(dir.join(MEDIA_DIR)).unwrap().count(), 4);
}

/// Un PDF scritto a mano: `pages` pagine di `w`×`h` punti, ognuna con un quadrato colorato.
fn pdf(path: &Path, pages: usize, w: u32, h: u32) {
    let kids: String = (0..pages).map(|i| format!("{} 0 R ", 3 + i)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {pages} >>"),
    ];
    let content = "1 0 0 rg 0 0 100 100 re f";
    for _ in 0..pages {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] /Contents {} 0 R >>",
            3 + pages
        ));
    }
    objects.push(format!(
        "<< /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    ));
    let mut out = String::from("%PDF-1.7\n");
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out += &format!("{} 0 obj\n{body}\nendobj\n", i + 1);
    }
    let xref = out.len();
    out += &format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for o in offsets {
        out += &format!("{o:010} 00000 n \n");
    }
    out += &format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    );
    std::fs::write(path, out).unwrap();
}

#[test]
fn ingest_di_un_pdf() {
    let src = temp("pdf-src");
    let deck = src.join("deck.pdf");
    pdf(&deck, 3, 960, 540);
    let dir = temp("pdf-proj").join("evento.playout");
    let format = OutputFormat {
        width: 1920,
        height: 1080,
        fps: 50,
    };
    let mut p = Project::create(&dir, "Prova", format).unwrap();

    let id = playout_media::ingest(&dir, &mut p, &deck).unwrap();
    let m = p.media(&id).unwrap();
    let info = m.info.as_ref().expect("info");
    assert_eq!((info.kind, info.pages), (MediaKind::Pdf, Some(3)));
    assert_eq!(m.preflight.status(), Level::Ok, "{:?}", m.preflight);
    assert!(is_jpeg(&project::thumb_path(&dir, &id)));

    // Disegno: foglio bianco al centro, quadrato rosso in basso a sinistra, bande nere
    // ai lati su un'uscita più larga del foglio.
    let mut slides = PdfDeck::open(&project::media_path(&dir, m)).unwrap();
    let rgba = slides.render(1, 2400, 1080).unwrap();
    let pixel = |x: usize, y: usize| &rgba[(y * 2400 + x) * 4..][..4];
    assert_eq!(pixel(10, 540), [0, 0, 0, 255], "banda");
    assert_eq!(pixel(1200, 540), [255, 255, 255, 255], "foglio");
    assert_eq!(pixel(260, 1060), [255, 0, 0, 255], "quadrato");
    assert!(slides.render(3, 320, 180).is_err());

    // Proporzioni diverse dopo un cambio di formato: avviso.
    p.format = OutputFormat {
        width: 1440,
        height: 1080,
        fps: 50,
    };
    playout_media::recheck(&dir, &mut p);
    assert_eq!(p.media[0].preflight.status(), Level::Warning);

    let broken = src.join("rotto.pdf");
    std::fs::write(&broken, b"%PDF-1.7\nniente").unwrap();
    let id = playout_media::ingest(&dir, &mut p, &broken).unwrap();
    let m = p.media(&id).unwrap();
    assert_eq!(m.preflight.status(), Level::Error);
    assert!(m.info.is_none());
}

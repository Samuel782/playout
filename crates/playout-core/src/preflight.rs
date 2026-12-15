//! Cosa c'è in un media e se è pronto per andare in onda in un dato formato.
//!
//! Le info le legge `playout-media`; qui ci sono solo le regole, funzioni pure.

use serde::{Deserialize, Serialize};

use crate::config::OutputFormat;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum MediaKind {
    Video,
    Image,
    /// Deck di slide. In [`MediaInfo::video`] c'è la misura della prima pagina, in punti.
    Pdf,
    /// Pagina web: nessun file, l'indirizzo sta in [`crate::project::Media::source`].
    Web,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct MediaInfo {
    pub kind: MediaKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<u32>")]
    pub duration_ms: Option<u64>,
    /// Pagine di un deck.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pages: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<VideoInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct VideoInfo {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    /// Frame rate come frazione; `0/1` = variabile (VFR).
    pub fps_num: u32,
    pub fps_den: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interlaced: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct AudioInfo {
    pub codec: String,
    pub channels: u32,
    pub rate: u32,
}

/// Esito, dal migliore al peggiore.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ts_rs::TS,
)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Level {
    #[default]
    Ok,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct Issue {
    pub level: Level,
    pub message: String,
}

/// Problemi trovati; nessun problema = ok.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(transparent)]
#[ts(export)]
pub struct Preflight(pub Vec<Issue>);

impl Preflight {
    pub fn status(&self) -> Level {
        self.0.iter().map(|i| i.level).max().unwrap_or_default()
    }

    pub fn warn(&mut self, message: impl Into<String>) {
        self.push(Level::Warning, message);
    }

    pub fn error(&mut self, message: impl Into<String>) {
        self.push(Level::Error, message);
    }

    fn push(&mut self, level: Level, message: impl Into<String>) {
        self.0.push(Issue {
            level,
            message: message.into(),
        });
    }
}

impl VideoInfo {
    pub fn is_vfr(&self) -> bool {
        self.fps_num == 0 || self.fps_den == 0
    }

    pub fn fps(&self) -> f64 {
        if self.is_vfr() {
            0.0
        } else {
            self.fps_num as f64 / self.fps_den as f64
        }
    }

    /// Frame rate leggibile: `50`, `29.97`, `VFR`.
    pub fn fps_label(&self) -> String {
        if self.is_vfr() {
            "VFR".into()
        } else if self.fps_num.is_multiple_of(self.fps_den) {
            (self.fps_num / self.fps_den).to_string()
        } else {
            format!("{:.2}", self.fps())
        }
    }
}

/// Controlla un media letto bene rispetto al formato di uscita.
pub fn check(info: &MediaInfo, format: &OutputFormat) -> Preflight {
    let mut p = Preflight::default();
    if info.kind == MediaKind::Web {
        // Si cattura alla risoluzione d'uscita: non c'è niente da confrontare.
        return p;
    }
    let Some(v) = &info.video else {
        p.error("nessuna traccia video");
        return p;
    };
    if v.width == 0 || v.height == 0 {
        p.error("dimensioni del video sconosciute");
        return p;
    }
    let pdf = info.kind == MediaKind::Pdf;
    // Un PDF è vettoriale: si disegna alla risoluzione che serve.
    if !pdf && (v.width < format.width || v.height < format.height) {
        p.warn(format!(
            "{}x{} sotto l'uscita {}x{}: verrà ingrandito",
            v.width, v.height, format.width, format.height
        ));
    }
    let (w, h) = (v.width as u64, v.height as u64);
    let (ow, oh) = (format.width as u64, format.height as u64);
    if (w * oh).abs_diff(h * ow) * 100 > h * ow {
        p.warn("proporzioni diverse dall'uscita: bande nere");
    }
    if pdf && info.pages.unwrap_or(0) == 0 {
        p.error("nessuna pagina");
    }
    if pdf || info.kind == MediaKind::Image {
        return p;
    }
    if !info.duration_ms.is_some_and(|d| d > 0) {
        p.error("durata sconosciuta o zero");
    }
    if v.is_vfr() {
        p.warn("frame rate variabile (VFR): il movimento può scattare");
    } else if !fps_fits(v.fps(), format.fps as f64) {
        p.warn(format!(
            "{} fps su uscita a {}: il movimento scatta",
            v.fps_label(),
            format.fps
        ));
    }
    if v.interlaced {
        p.warn("video interlacciato");
    }
    match &info.audio {
        None => p.warn("senza audio"),
        Some(a) if a.channels == 1 => p.warn("audio mono"),
        Some(_) => {}
    }
    p
}

/// Va bene se un frame rate è multiplo dell'altro (25 su 50, 50 su 25, 30 su 60).
fn fps_fits(fps: f64, out: f64) -> bool {
    let whole = |r: f64| r >= 1.0 && (r - r.round()).abs() < 0.005 * r.round();
    whole(out / fps) || whole(fps / out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(w: u32, h: u32, num: u32, den: u32) -> MediaInfo {
        MediaInfo {
            kind: MediaKind::Video,
            container: None,
            duration_ms: Some(8000),
            pages: None,
            video: Some(VideoInfo {
                codec: "H.264".into(),
                width: w,
                height: h,
                fps_num: num,
                fps_den: den,
                interlaced: false,
            }),
            audio: Some(AudioInfo {
                codec: "AAC".into(),
                channels: 2,
                rate: 48000,
            }),
        }
    }

    const HD50: OutputFormat = OutputFormat {
        width: 1920,
        height: 1080,
        fps: 50,
    };

    fn messages(p: &Preflight) -> Vec<String> {
        p.0.iter().map(|i| i.message.clone()).collect()
    }

    #[test]
    fn clip_giusta_e_ok() {
        assert_eq!(
            check(&video(1920, 1080, 50, 1), &HD50),
            Preflight::default()
        );
        assert_eq!(check(&video(3840, 2160, 25, 1), &HD50).status(), Level::Ok);
        let ntsc = OutputFormat { fps: 30, ..HD50 };
        assert_eq!(
            check(&video(1920, 1080, 30000, 1001), &ntsc).status(),
            Level::Ok
        );
    }

    #[test]
    fn avvisi() {
        let p = check(&video(1440, 1080, 30000, 1001), &HD50);
        assert_eq!(p.status(), Level::Warning);
        let m = messages(&p);
        assert!(m[0].contains("1440x1080 sotto"), "{m:?}");
        assert!(m[1].contains("bande"), "{m:?}");
        assert!(m[2].contains("29.97 fps"), "{m:?}");

        let mut i = video(1920, 1080, 0, 1);
        i.audio = None;
        let m = messages(&check(&i, &HD50)).join("|");
        assert!(m.contains("VFR") && m.contains("senza audio"), "{m}");

        let mut i = video(1920, 1080, 50, 1);
        i.audio.as_mut().unwrap().channels = 1;
        i.video.as_mut().unwrap().interlaced = true;
        let m = messages(&check(&i, &HD50)).join("|");
        assert!(m.contains("mono") && m.contains("interlacciato"), "{m}");
    }

    #[test]
    fn errori() {
        let mut i = video(1920, 1080, 50, 1);
        i.duration_ms = Some(0);
        assert_eq!(check(&i, &HD50).status(), Level::Error);
        i.video = None;
        assert_eq!(messages(&check(&i, &HD50)), ["nessuna traccia video"]);
    }

    #[test]
    fn immagine_senza_regole_di_tempo() {
        let mut i = video(3200, 2400, 0, 1);
        i.kind = MediaKind::Image;
        i.duration_ms = None;
        i.audio = None;
        let m = messages(&check(&i, &HD50));
        assert_eq!(m.len(), 1, "{m:?}");
        assert!(m[0].contains("bande"));
    }

    #[test]
    fn pdf_solo_proporzioni_e_pagine() {
        let mut i = video(960, 540, 0, 1);
        i.kind = MediaKind::Pdf;
        i.duration_ms = None;
        i.audio = None;
        i.pages = Some(3);
        assert_eq!(check(&i, &HD50), Preflight::default());
        i.video.as_mut().unwrap().width = 720;
        assert!(messages(&check(&i, &HD50))[0].contains("bande"));
        i.pages = Some(0);
        assert_eq!(check(&i, &HD50).status(), Level::Error);
    }

    #[test]
    fn json_compatto() {
        let mut p = Preflight::default();
        p.warn("audio mono");
        assert_eq!(
            serde_json::to_string(&p).unwrap(),
            r#"[{"level":"warning","message":"audio mono"}]"#
        );
    }
}

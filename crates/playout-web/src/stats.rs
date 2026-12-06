//! Statistiche di cattura: frame al secondo, buchi tra un frame e l'altro, livello audio.

use std::time::{Duration, Instant};

/// Accumula i frame e i campioni audio arrivati in una finestra di misura.
#[derive(Debug, Clone)]
pub struct CaptureStats {
    started: Instant,
    last_frame: Option<Instant>,
    frames: u64,
    max_gap: Duration,
    audio: AudioLevel,
}

/// Energia di un blocco di campioni. Si calcola fuori da ogni lock, poi si somma.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AudioLevel {
    sum_sq: f64,
    samples: u64,
}

impl AudioLevel {
    pub fn of(samples: &[f32]) -> Self {
        let sum_sq = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
        Self {
            sum_sq,
            samples: samples.len() as u64,
        }
    }

    /// Livello RMS in dBFS, `None` se non ci sono campioni.
    pub fn rms_db(&self) -> Option<f32> {
        (self.samples > 0).then(|| to_db((self.sum_sq / self.samples as f64).sqrt() as f32))
    }
}

/// Riepilogo di una finestra di misura.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatsSummary {
    pub fps: f64,
    pub max_gap: Duration,
    /// Livello RMS in dBFS (`None` se non è arrivato audio).
    pub audio_rms_db: Option<f32>,
}

impl Default for CaptureStats {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl CaptureStats {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            last_frame: None,
            frames: 0,
            max_gap: Duration::ZERO,
            audio: AudioLevel::default(),
        }
    }

    pub fn on_frame(&mut self, now: Instant) {
        if let Some(prev) = self.last_frame {
            self.max_gap = self.max_gap.max(now.saturating_duration_since(prev));
        }
        self.last_frame = Some(now);
        self.frames += 1;
    }

    pub fn add_audio(&mut self, level: AudioLevel) {
        self.audio.sum_sq += level.sum_sq;
        self.audio.samples += level.samples;
    }

    pub fn summary(&self, now: Instant) -> StatsSummary {
        let secs = now.saturating_duration_since(self.started).as_secs_f64();
        StatsSummary {
            fps: if secs > 0.0 {
                self.frames as f64 / secs
            } else {
                0.0
            },
            max_gap: self.max_gap,
            audio_rms_db: self.audio.rms_db(),
        }
    }

    /// Restituisce il riepilogo e riparte da zero (per le misure al secondo).
    pub fn take(&mut self, now: Instant) -> StatsSummary {
        let s = self.summary(now);
        let last = self.last_frame;
        *self = Self::new(now);
        self.last_frame = last;
        s
    }
}

/// Ampiezza lineare → dBFS, con un pavimento a -120 dB per il silenzio.
pub fn to_db(amplitude: f32) -> f32 {
    if amplitude <= 1e-6 {
        -120.0
    } else {
        20.0 * amplitude.log10()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_e_buco_massimo() {
        let t0 = Instant::now();
        let mut s = CaptureStats::new(t0);
        for i in 0..50 {
            s.on_frame(t0 + Duration::from_millis(20 * i));
        }
        // buco di 100 ms
        s.on_frame(t0 + Duration::from_millis(20 * 49 + 100));
        let sum = s.summary(t0 + Duration::from_secs(1));
        assert_eq!(s.frames, 51);
        assert!((sum.fps - 51.0).abs() < 1e-9);
        assert_eq!(sum.max_gap, Duration::from_millis(100));
    }

    #[test]
    fn livello_audio() {
        let mut s = CaptureStats::default();
        assert_eq!(s.summary(Instant::now()).audio_rms_db, None);
        // onda quadra a 0.1 → RMS 0.1 = -20 dBFS
        let samples: Vec<f32> = (0..480)
            .map(|i| if i % 2 == 0 { 0.1 } else { -0.1 })
            .collect();
        s.add_audio(AudioLevel::of(&samples));
        let db = s.summary(Instant::now()).audio_rms_db.unwrap();
        assert!((db + 20.0).abs() < 0.01);
    }

    #[test]
    fn take_azzera_ma_tiene_l_ultimo_frame() {
        let t0 = Instant::now();
        let mut s = CaptureStats::new(t0);
        s.on_frame(t0);
        s.take(t0 + Duration::from_millis(10));
        s.on_frame(t0 + Duration::from_millis(30));
        assert_eq!(s.frames, 1);
        assert_eq!(s.max_gap, Duration::from_millis(30));
    }

    #[test]
    fn silenzio_ha_un_pavimento() {
        assert_eq!(to_db(0.0), -120.0);
        assert!((to_db(1.0)).abs() < 1e-6);
    }
}

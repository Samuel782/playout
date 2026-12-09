//! Configurazione dell'applicazione, letta da un file TOML.
//!
//! Percorso di default: `~/Library/Application Support/Playout/config.toml` su macOS,
//! `%APPDATA%\Playout\config\config.toml` su Windows. Ogni campo ha un default, quindi
//! un file vuoto o mancante è valido.

use std::path::{Path, PathBuf};

use std::fmt;
use std::str::FromStr;

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Formato di uscita della sala.
    pub output: OutputFormat,
    /// Porta del server di controllo (Fase 4).
    pub server_port: u16,
    pub ndi: NdiConfig,
    pub audio: AudioConfig,
}

/// Uscita NDI.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NdiConfig {
    pub enabled: bool,
    /// Nome della sorgente; in OBS appare come `MACCHINA (nome)`.
    pub name: String,
}

/// Uscita su scheda audio.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    pub enabled: bool,
    /// Nome o id della scheda (`playout audio-devices`); vuoto = scheda di default.
    pub device: String,
    /// Canali della scheda (da 1) per sinistro e destro.
    pub channels: [u32; 2],
    /// Ritardo (positivo) o anticipo (negativo) in ms, per allinearla alle altre uscite.
    pub offset_ms: i64,
}

impl Default for NdiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            name: "Playout".into(),
        }
    }
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            device: String::new(),
            channels: [1, 2],
            offset_ms: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(default, deny_unknown_fields)]
#[ts(export)]
pub struct OutputFormat {
    pub width: u32,
    pub height: u32,
    /// Frame al secondo (interi: 25, 30, 50, 60).
    pub fps: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            output: OutputFormat::default(),
            server_port: 7480,
            ndi: NdiConfig::default(),
            audio: AudioConfig::default(),
        }
    }
}

impl Default for OutputFormat {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 50,
        }
    }
}

/// Forma `1080p50` (16:9), come si scrive nella CLI.
impl FromStr for OutputFormat {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> anyhow::Result<Self> {
        let (h, fps) = s
            .split_once('p')
            .context("formato atteso come <altezza>p<fps>, es. 1080p50")?;
        let height: u32 = h.parse().context("altezza non valida")?;
        let fps: u32 = fps.parse().context("fps non validi")?;
        if height == 0 || !height.is_multiple_of(9) || !(1..=120).contains(&fps) {
            bail!("formato non valido: {s}");
        }
        Ok(Self {
            width: height / 9 * 16,
            height,
            fps,
        })
    }
}

/// `1080p50`, o `1440x1080p25` se non è 16:9.
impl fmt::Display for OutputFormat {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if self.width * 9 != self.height * 16 {
            write!(f, "{}x", self.width)?;
        }
        write!(f, "{}p{}", self.height, self.fps)
    }
}

impl Config {
    /// Percorso del file di configurazione di default per l'utente corrente.
    pub fn default_path() -> Option<PathBuf> {
        directories::ProjectDirs::from("", "", "Playout")
            .map(|d| d.config_dir().join("config.toml"))
    }

    /// Legge la configurazione; se il file non esiste restituisce i default.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                Self::from_toml(&text).with_context(|| format!("config {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("lettura di {}", path.display())),
        }
    }

    pub fn from_toml(text: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str(text)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_vuoto_usa_i_default() {
        assert_eq!(Config::from_toml("").unwrap(), Config::default());
    }

    #[test]
    fn override_parziale() {
        let c = Config::from_toml("[output]\nwidth = 3840\nheight = 2160\n").unwrap();
        assert_eq!(
            c.output,
            OutputFormat {
                width: 3840,
                height: 2160,
                fps: 50
            }
        );
        assert_eq!(c.server_port, 7480);
    }

    #[test]
    fn uscite() {
        let c = Config::from_toml(
            "[ndi]\nenabled = true\n[audio]\ndevice = \"MOTU\"\nchannels = [3, 4]\n",
        )
        .unwrap();
        assert!(c.ndi.enabled);
        assert_eq!(c.ndi.name, "Playout");
        assert_eq!(c.audio.device, "MOTU");
        assert_eq!(c.audio.channels, [3, 4]);
        assert!(c.audio.enabled);
    }

    #[test]
    fn formato_testo() {
        let f: OutputFormat = "2160p50".parse().unwrap();
        assert_eq!((f.width, f.height, f.fps), (3840, 2160, 50));
        assert_eq!(f.to_string(), "2160p50");
        let f = OutputFormat {
            width: 1440,
            height: 1080,
            fps: 25,
        };
        assert_eq!(f.to_string(), "1440x1080p25");
        for bad in ["1080", "1000p50", "1080p0", "p50"] {
            assert!(bad.parse::<OutputFormat>().is_err(), "{bad}");
        }
    }

    #[test]
    fn campo_sconosciuto_e_un_errore() {
        assert!(Config::from_toml("porta = 1").is_err());
    }

    #[test]
    fn file_mancante_usa_i_default() {
        let c = Config::load(Path::new("/non/esiste/config.toml")).unwrap();
        assert_eq!(c, Config::default());
    }
}

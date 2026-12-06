//! Configurazione dell'applicazione, letta da un file TOML.
//!
//! Percorso di default: `~/Library/Application Support/Playout/config.toml` su macOS,
//! `%APPDATA%\Playout\config\config.toml` su Windows. Ogni campo ha un default, quindi
//! un file vuoto o mancante è valido.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Formato di uscita della sala.
    pub output: OutputFormat,
    /// Porta del server di controllo (Fase 4).
    pub server_port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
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
    fn campo_sconosciuto_e_un_errore() {
        assert!(Config::from_toml("porta = 1").is_err());
    }

    #[test]
    fn file_mancante_usa_i_default() {
        let c = Config::load(Path::new("/non/esiste/config.toml")).unwrap();
        assert_eq!(c, Config::default());
    }
}

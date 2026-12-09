//! Progetto di un evento: Evento → Sale → Sessioni → Panel → Relatori → Contributi, più la
//! libreria dei media.
//!
//! Su disco è una cartella portabile:
//! ```text
//! evento.playout/
//!   project.json   tutto lo stato
//!   media/         copie dei file
//!   thumbs/        miniature (<id media>.jpg)
//! ```

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::OutputFormat;
use crate::preflight::{MediaInfo, Preflight};

pub const PROJECT_FILE: &str = "project.json";
pub const MEDIA_DIR: &str = "media";
pub const THUMBS_DIR: &str = "thumbs";
/// Versione del formato di `project.json`.
pub const VERSION: u32 = 1;

/// Id corto e casuale, es. `k3f9q2`.
pub type Id = String;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub version: u32,
    /// Nome dell'evento.
    pub name: String,
    /// Formato di uscita: il preflight confronta i media con questo.
    pub format: OutputFormat,
    #[serde(default)]
    pub rooms: Vec<Room>,
    #[serde(default)]
    pub media: Vec<Media>,
}

/// Sala: una macchina di playout con le sue uscite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Room {
    pub id: Id,
    pub name: String,
    #[serde(default)]
    pub sessions: Vec<Session>,
}

/// Sessione, es. "Mattina".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: Id,
    pub name: String,
    #[serde(default)]
    pub panels: Vec<Panel>,
}

/// Panel o intervento.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Panel {
    pub id: Id,
    pub name: String,
    /// Orario previsto, `HH:MM`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moderator: Option<String>,
    #[serde(default)]
    pub speakers: Vec<Speaker>,
}

/// Relatore: i dati servono anche alle grafiche.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Speaker {
    pub id: Id,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    #[serde(default)]
    pub items: Vec<Item>,
}

/// Contributo: un media con le sue impostazioni di messa in onda.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: Id,
    /// Id del media nella libreria.
    pub media: Id,
    /// Punto di inizio e di fine, in ms dall'inizio del file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub looping: bool,
    #[serde(default = "one")]
    pub volume: f64,
    #[serde(default)]
    pub end_action: EndAction,
}

/// Cosa succede quando la clip finisce.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EndAction {
    /// Resta l'ultimo frame.
    #[default]
    Hold,
    /// Si va in nero.
    Black,
}

/// File nella libreria del progetto.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Media {
    pub id: Id,
    /// Nome del file dentro `media/`.
    pub file: String,
    /// Percorso da cui è stato importato.
    pub source: String,
    /// Dimensione in byte.
    pub size: u64,
    /// Cosa c'è dentro; `None` se il file non si legge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<MediaInfo>,
    #[serde(default)]
    pub preflight: Preflight,
}

fn is_false(b: &bool) -> bool {
    !b
}

fn one() -> f64 {
    1.0
}

impl Item {
    pub fn new(id: Id, media: Id) -> Self {
        Self {
            id,
            media,
            in_ms: None,
            out_ms: None,
            looping: false,
            volume: 1.0,
            end_action: EndAction::Hold,
        }
    }
}

impl Project {
    pub fn new(name: &str, format: OutputFormat) -> Self {
        Self {
            version: VERSION,
            name: name.into(),
            format,
            rooms: Vec::new(),
            media: Vec::new(),
        }
    }

    /// Crea la cartella del progetto (che non deve esistere o deve essere vuota).
    pub fn create(dir: &Path, name: &str, format: OutputFormat) -> Result<Self> {
        if dir.exists() && dir.read_dir()?.next().is_some() {
            bail!("{} esiste già e non è vuota", dir.display());
        }
        for sub in [MEDIA_DIR, THUMBS_DIR] {
            std::fs::create_dir_all(dir.join(sub))
                .with_context(|| format!("creazione di {}", dir.display()))?;
        }
        let project = Self::new(name, format);
        project.save(dir)?;
        Ok(project)
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(PROJECT_FILE);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("lettura di {}", path.display()))?;
        let project: Self =
            serde_json::from_str(&text).with_context(|| format!("progetto {}", path.display()))?;
        if project.version > VERSION {
            bail!(
                "il progetto è della versione {}, questa app legge fino alla {VERSION}",
                project.version
            );
        }
        Ok(project)
    }

    /// Salva in modo sicuro: scrive un file temporaneo e lo rinomina sopra il vecchio.
    pub fn save(&self, dir: &Path) -> Result<()> {
        let path = dir.join(PROJECT_FILE);
        let tmp = dir.join(format!("{PROJECT_FILE}.tmp"));
        let mut text = serde_json::to_string_pretty(self)?;
        text.push('\n');
        std::fs::write(&tmp, text).with_context(|| format!("scrittura di {}", tmp.display()))?;
        std::fs::rename(&tmp, &path).with_context(|| format!("scrittura di {}", path.display()))
    }

    /// Nuovo id, diverso da tutti quelli del progetto.
    pub fn new_id(&self) -> Id {
        loop {
            let id = random_id();
            if !self.ids().any(|i| i == id) {
                return id;
            }
        }
    }

    fn ids(&self) -> impl Iterator<Item = &str> {
        let media = self.media.iter().map(|m| m.id.as_str());
        let rooms = self.rooms.iter().flat_map(|r| {
            std::iter::once(r.id.as_str()).chain(r.sessions.iter().flat_map(|s| {
                std::iter::once(s.id.as_str()).chain(s.panels.iter().flat_map(|p| {
                    std::iter::once(p.id.as_str()).chain(p.speakers.iter().flat_map(|sp| {
                        std::iter::once(sp.id.as_str())
                            .chain(sp.items.iter().map(|i| i.id.as_str()))
                    }))
                }))
            }))
        });
        media.chain(rooms)
    }

    pub fn media(&self, id: &str) -> Option<&Media> {
        self.media.iter().find(|m| m.id == id)
    }

    pub fn room_mut(&mut self, key: &str) -> Result<&mut Room> {
        find(self.rooms.iter_mut(), key, "sala:")
    }

    pub fn session_mut(&mut self, key: &str) -> Result<&mut Session> {
        let all = self.rooms.iter_mut().flat_map(|r| &mut r.sessions);
        find(all, key, "sessione:")
    }

    pub fn panel_mut(&mut self, key: &str) -> Result<&mut Panel> {
        let all = self
            .rooms
            .iter_mut()
            .flat_map(|r| &mut r.sessions)
            .flat_map(|s| &mut s.panels);
        find(all, key, "panel:")
    }

    pub fn speaker_mut(&mut self, key: &str) -> Result<&mut Speaker> {
        let all = self
            .rooms
            .iter_mut()
            .flat_map(|r| &mut r.sessions)
            .flat_map(|s| &mut s.panels)
            .flat_map(|p| &mut p.speakers);
        find(all, key, "relatore:")
    }
}

/// Elementi con id e nome, cercabili dalla CLI.
trait Named {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
}

macro_rules! named {
    ($($t:ty),*) => {$(
        impl Named for $t {
            fn id(&self) -> &str { &self.id }
            fn name(&self) -> &str { &self.name }
        }
    )*};
}
named!(Room, Session, Panel, Speaker);

/// Trova per id, o per nome (maiuscole indifferenti) se il nome è unico.
fn find<'a, T: Named>(
    items: impl Iterator<Item = &'a mut T>,
    key: &str,
    what: &str,
) -> Result<&'a mut T> {
    let mut items: Vec<_> = items.collect();
    if let Some(i) = items.iter().position(|t| t.id() == key) {
        return Ok(items.swap_remove(i));
    }
    items.retain(|t| t.name().eq_ignore_ascii_case(key));
    match items.len() {
        1 => Ok(items.remove(0)),
        0 => bail!("{what} «{key}» non c'è"),
        _ => {
            let ids: Vec<_> = items.iter().map(|t| t.id()).collect();
            bail!(
                "{what} «{key}» non è un nome unico, usa l'id ({})",
                ids.join(", ")
            )
        }
    }
}

fn random_id() -> Id {
    const ALPHABET: &[u8] = b"abcdefghijkmnpqrstuvwxyz23456789";
    // RandomState ha chiavi casuali per istanza: basta per id corti.
    let mut n = RandomState::new().build_hasher().finish();
    (0..6)
        .map(|_| {
            let c = ALPHABET[(n % ALPHABET.len() as u64) as usize] as char;
            n /= ALPHABET.len() as u64;
            c
        })
        .collect()
}

/// Percorso di un media dentro la cartella del progetto.
pub fn media_path(dir: &Path, media: &Media) -> PathBuf {
    dir.join(MEDIA_DIR).join(&media.file)
}

/// Percorso della miniatura di un media.
pub fn thumb_path(dir: &Path, media_id: &str) -> PathBuf {
    dir.join(THUMBS_DIR).join(format!("{media_id}.jpg"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Project {
        let mut p = Project::new("Congresso", OutputFormat::default());
        p.rooms.push(Room {
            id: "r1".into(),
            name: "Sala A".into(),
            sessions: vec![Session {
                id: "s1".into(),
                name: "Mattina".into(),
                panels: vec![Panel {
                    id: "p1".into(),
                    name: "Apertura".into(),
                    start: Some("09:30".into()),
                    moderator: None,
                    speakers: vec![Speaker {
                        id: "sp1".into(),
                        name: "Mario Rossi".into(),
                        role: Some("CEO".into()),
                        organization: None,
                        items: vec![Item::new("i1".into(), "m1".into())],
                    }],
                }],
            }],
        });
        p.rooms.push(Room {
            id: "r2".into(),
            name: "Sala B".into(),
            sessions: vec![Session {
                id: "s2".into(),
                name: "mattina".into(),
                panels: vec![],
            }],
        });
        p
    }

    #[test]
    fn salva_e_rilegge() {
        let dir = std::env::temp_dir().join(format!("playout-project-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Project::create(&dir, "Congresso", OutputFormat::default()).unwrap();
        assert!(dir.join(MEDIA_DIR).is_dir() && dir.join(THUMBS_DIR).is_dir());
        assert!(Project::create(&dir, "Di nuovo", OutputFormat::default()).is_err());
        let p = sample();
        p.save(&dir).unwrap();
        assert_eq!(Project::load(&dir).unwrap(), p);
        assert!(!dir.join("project.json.tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn versione_futura_rifiutata() {
        let dir = std::env::temp_dir().join(format!("playout-future-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut p = sample();
        p.version = VERSION + 1;
        p.save(&dir).unwrap();
        assert!(Project::load(&dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn json_essenziale() {
        let item = Item::new("i1".into(), "m1".into());
        assert_eq!(
            serde_json::to_string(&item).unwrap(),
            r#"{"id":"i1","media":"m1","volume":1.0,"end_action":"hold"}"#
        );
    }

    #[test]
    fn cerca_per_id_o_nome() {
        let mut p = sample();
        assert_eq!(p.room_mut("sala a").unwrap().id, "r1");
        assert_eq!(p.room_mut("r2").unwrap().name, "Sala B");
        assert_eq!(p.speaker_mut("Mario Rossi").unwrap().id, "sp1");
        assert_eq!(p.panel_mut("p1").unwrap().name, "Apertura");
        let err = p.session_mut("Mattina").unwrap_err().to_string();
        assert!(err.contains("s1") && err.contains("s2"), "{err}");
        assert_eq!(p.session_mut("s2").unwrap().name, "mattina");
        assert!(p.room_mut("Sala C").is_err());
    }

    #[test]
    fn id_nuovi_e_unici() {
        let p = sample();
        let a = p.new_id();
        assert_eq!(a.len(), 6);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(a, p.new_id());
    }
}

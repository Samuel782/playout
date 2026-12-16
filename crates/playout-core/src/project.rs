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
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::OutputFormat;
use crate::preflight::{Level, MediaInfo, Preflight};
use crate::section::Section;

pub const PROJECT_FILE: &str = "project.json";
pub const MEDIA_DIR: &str = "media";
pub const THUMBS_DIR: &str = "thumbs";
/// Versione del formato di `project.json`.
pub const VERSION: u32 = 1;

/// Id corto e casuale, es. `k3f9q2`.
pub type Id = String;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct Room {
    pub id: Id,
    pub name: String,
    #[serde(default)]
    pub sessions: Vec<Session>,
}

/// Sessione, es. "Mattina".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct Session {
    pub id: Id,
    pub name: String,
    #[serde(default)]
    pub panels: Vec<Panel>,
}

/// Panel o intervento.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct Panel {
    pub id: Id,
    pub name: String,
    /// Orario previsto, `HH:MM`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<TimeOfDay>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moderator: Option<String>,
    #[serde(default)]
    pub speakers: Vec<Speaker>,
}

/// Relatore: i dati servono anche alle grafiche.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct Item {
    pub id: Id,
    /// Id del media nella libreria.
    pub media: Id,
    /// Punto di inizio e di fine, in ms dall'inizio del file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<u32>")]
    pub in_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<u32>")]
    pub out_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub looping: bool,
    #[serde(default = "one")]
    pub volume: f64,
    #[serde(default)]
    pub end_action: EndAction,
    /// Per una pagina web: mostra solo questa parte invece della pagina intera.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub section: Option<Section>,
}

/// Cosa succede quando la clip finisce.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum EndAction {
    /// Resta l'ultimo frame.
    #[default]
    Hold,
    /// Si va in nero.
    Black,
}

/// File nella libreria del progetto.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[ts(export)]
pub struct Media {
    pub id: Id,
    /// Nome del file dentro `media/`; vuoto per una pagina web.
    pub file: String,
    /// Percorso da cui è stato importato; per una pagina web, il suo indirizzo.
    pub source: String,
    /// Dimensione in byte.
    #[ts(type = "number")]
    pub size: u64,
    /// Cosa c'è dentro; `None` se il file non si legge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<MediaInfo>,
    #[serde(default)]
    pub preflight: Preflight,
}

impl Media {
    /// L'indirizzo, se è una pagina web (che non ha file).
    pub fn url(&self) -> Option<&str> {
        self.file.is_empty().then_some(self.source.as_str())
    }
}

fn one() -> f64 {
    1.0
}

/// Orario del giorno, `HH:MM` nel JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ts_rs::TS)]
#[serde(try_from = "String", into = "String")]
#[ts(export, type = "string")]
pub struct TimeOfDay {
    pub hour: u8,
    pub minute: u8,
}

impl FromStr for TimeOfDay {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let parsed = s.split_once(':').and_then(|(h, m)| {
            let two_digits = |x: &str| x.len() == 2 && x.bytes().all(|b| b.is_ascii_digit());
            let ok = two_digits(h) && two_digits(m);
            let (hour, minute) = (h.parse().ok()?, m.parse().ok()?);
            (ok && hour < 24 && minute < 60).then_some(Self { hour, minute })
        });
        parsed.with_context(|| format!("orario atteso come HH:MM, es. 09:30 (non {s:?})"))
    }
}

impl TryFrom<String> for TimeOfDay {
    type Error = anyhow::Error;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

impl From<TimeOfDay> for String {
    fn from(t: TimeOfDay) -> Self {
        t.to_string()
    }
}

impl fmt::Display for TimeOfDay {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:02}:{:02}", self.hour, self.minute)
    }
}

impl Speaker {
    /// Ruolo e organizzazione, es. `CEO, ACME`.
    pub fn subtitle(&self) -> Option<String> {
        let parts: Vec<&str> = [self.role.as_deref(), self.organization.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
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
        let media = self.media.iter().map(|m| &m.id);
        let rooms = self.rooms.iter().map(|r| &r.id);
        let sessions = self.sessions().map(|s| &s.id);
        let panels = self.panels().map(|p| &p.id);
        let speakers = self.speakers().map(|s| &s.id);
        let items = self.items().map(|i| &i.id);
        media
            .chain(rooms)
            .chain(sessions)
            .chain(panels)
            .chain(speakers)
            .chain(items)
            .map(String::as_str)
    }

    pub fn sessions(&self) -> impl Iterator<Item = &Session> {
        self.rooms.iter().flat_map(|r| &r.sessions)
    }

    pub fn panels(&self) -> impl Iterator<Item = &Panel> {
        self.sessions().flat_map(|s| &s.panels)
    }

    pub fn speakers(&self) -> impl Iterator<Item = &Speaker> {
        self.panels().flat_map(|p| &p.speakers)
    }

    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.speakers().flat_map(|s| &s.items)
    }

    pub fn media(&self, id: &str) -> Option<&Media> {
        self.media.iter().find(|m| m.id == id)
    }

    pub fn item(&self, id: &str) -> Option<&Item> {
        self.items().find(|i| i.id == id)
    }

    /// Il media è usato da almeno un contributo?
    pub fn is_used(&self, media: &str) -> bool {
        self.items().any(|i| i.media == media)
    }

    /// Quanti media hanno questo esito di preflight.
    pub fn count_status(&self, level: Level) -> usize {
        self.media
            .iter()
            .filter(|m| m.preflight.status() == level)
            .count()
    }

    pub fn room_mut(&mut self, key: &str) -> Result<&mut Room> {
        find(self.rooms.iter_mut(), key, "sala:", |r| (&r.id, &r.name))
    }

    pub fn session_mut(&mut self, key: &str) -> Result<&mut Session> {
        find(self.sessions_mut(), key, "sessione:", |s| (&s.id, &s.name))
    }

    pub fn panel_mut(&mut self, key: &str) -> Result<&mut Panel> {
        find(self.panels_mut(), key, "panel:", |p| (&p.id, &p.name))
    }

    pub fn speaker_mut(&mut self, key: &str) -> Result<&mut Speaker> {
        find(self.speakers_mut(), key, "relatore:", |s| (&s.id, &s.name))
    }

    pub fn sessions_mut(&mut self) -> impl Iterator<Item = &mut Session> {
        self.rooms.iter_mut().flat_map(|r| &mut r.sessions)
    }

    pub fn panels_mut(&mut self) -> impl Iterator<Item = &mut Panel> {
        self.sessions_mut().flat_map(|s| &mut s.panels)
    }

    pub fn speakers_mut(&mut self) -> impl Iterator<Item = &mut Speaker> {
        self.panels_mut().flat_map(|p| &mut p.speakers)
    }

    pub fn add_room(&mut self, name: &str) -> Id {
        let id = self.new_id();
        self.rooms.push(Room {
            id: id.clone(),
            name: name.into(),
            sessions: Vec::new(),
        });
        id
    }

    /// Aggiunge una sessione alla sala `room` (id o nome).
    pub fn add_session(&mut self, room: &str, name: &str) -> Result<Id> {
        let id = self.new_id();
        self.room_mut(room)?.sessions.push(Session {
            id: id.clone(),
            name: name.into(),
            panels: Vec::new(),
        });
        Ok(id)
    }

    pub fn add_panel(
        &mut self,
        session: &str,
        name: &str,
        start: Option<TimeOfDay>,
        moderator: Option<String>,
    ) -> Result<Id> {
        let id = self.new_id();
        self.session_mut(session)?.panels.push(Panel {
            id: id.clone(),
            name: name.into(),
            start,
            moderator,
            speakers: Vec::new(),
        });
        Ok(id)
    }

    pub fn add_speaker(
        &mut self,
        panel: &str,
        name: &str,
        role: Option<String>,
        organization: Option<String>,
    ) -> Result<Id> {
        let id = self.new_id();
        self.panel_mut(panel)?.speakers.push(Speaker {
            id: id.clone(),
            name: name.into(),
            role,
            organization,
            items: Vec::new(),
        });
        Ok(id)
    }

    /// Aggiunge al relatore un contributo con le impostazioni di default; restituisce il
    /// contributo per cambiarle.
    pub fn add_item(&mut self, speaker: &str, media: Id) -> Result<&mut Item> {
        let id = self.new_id();
        let items = &mut self.speaker_mut(speaker)?.items;
        items.push(Item {
            id,
            media,
            in_ms: None,
            out_ms: None,
            looping: false,
            volume: 1.0,
            end_action: EndAction::Hold,
            section: None,
        });
        Ok(items.last_mut().expect("appena aggiunto"))
    }
}

/// Modifiche alla struttura: rinomina, togli, sposta. Qui gli elementi si indicano solo per
/// id (le usa il server, dove il nome non basta).
impl Project {
    /// Rinomina una sala, sessione, panel o relatore.
    pub fn rename(&mut self, id: &str, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            bail!("il nome non può essere vuoto");
        }
        let slot = if let Some(r) = self.rooms.iter_mut().find(|r| r.id == id) {
            &mut r.name
        } else if let Some(s) = self.sessions_mut().find(|s| s.id == id) {
            &mut s.name
        } else if let Some(p) = self.panels_mut().find(|p| p.id == id) {
            &mut p.name
        } else if let Some(s) = self.speakers_mut().find(|s| s.id == id) {
            &mut s.name
        } else {
            bail!("«{id}» non c'è");
        };
        *slot = name.into();
        Ok(())
    }

    pub fn item_mut(&mut self, id: &str) -> Result<&mut Item> {
        self.speakers_mut()
            .flat_map(|s| &mut s.items)
            .find(|i| i.id == id)
            .with_context(|| format!("contributo «{id}» non c'è"))
    }

    /// Toglie un elemento con tutto quello che contiene. Un media si toglie solo se nessun
    /// contributo lo usa, e torna indietro: i file li cancella il chiamante.
    pub fn remove(&mut self, id: &str) -> Result<Option<Media>> {
        let found = take(std::iter::once(&mut self.rooms), id).is_some()
            || take(self.rooms.iter_mut().map(|r| &mut r.sessions), id).is_some()
            || take(self.sessions_mut().map(|s| &mut s.panels), id).is_some()
            || take(self.panels_mut().map(|p| &mut p.speakers), id).is_some()
            || take(self.speakers_mut().map(|s| &mut s.items), id).is_some();
        if found {
            return Ok(None);
        }
        if self.media(id).is_some() {
            if self.is_used(id) {
                bail!("il media «{id}» è usato da un contributo");
            }
            return Ok(take(std::iter::once(&mut self.media), id));
        }
        bail!("«{id}» non c'è")
    }

    /// Sposta un elemento in `parent` (sala per una sessione, sessione per un panel, panel
    /// per un relatore, relatore per un contributo) alla posizione `index`. Le sale si
    /// spostano solo fra loro: `parent` è ignorato.
    pub fn move_to(&mut self, id: &str, parent: &str, index: usize) -> Result<()> {
        if let Some(i) = self.rooms.iter().position(|r| r.id == id) {
            let room = self.rooms.remove(i);
            insert(&mut self.rooms, index, room);
        } else if self.sessions().any(|s| s.id == id) {
            self.room_mut(parent)?;
            let it = take(self.rooms.iter_mut().map(|r| &mut r.sessions), id);
            insert(
                &mut self.room_mut(parent)?.sessions,
                index,
                it.expect("c'è"),
            );
        } else if self.panels().any(|p| p.id == id) {
            self.session_mut(parent)?;
            let it = take(self.sessions_mut().map(|s| &mut s.panels), id);
            insert(
                &mut self.session_mut(parent)?.panels,
                index,
                it.expect("c'è"),
            );
        } else if self.speakers().any(|s| s.id == id) {
            self.panel_mut(parent)?;
            let it = take(self.panels_mut().map(|p| &mut p.speakers), id);
            insert(
                &mut self.panel_mut(parent)?.speakers,
                index,
                it.expect("c'è"),
            );
        } else if self.items().any(|i| i.id == id) {
            self.speaker_mut(parent)?;
            let it = take(self.speakers_mut().map(|s| &mut s.items), id);
            insert(
                &mut self.speaker_mut(parent)?.items,
                index,
                it.expect("c'è"),
            );
        } else {
            bail!("«{id}» non c'è");
        }
        Ok(())
    }

    /// Contributo dopo `id` nell'ordine del rundown, dentro la stessa sala.
    pub fn next_item(&self, id: &str) -> Option<&Item> {
        let room = self.rooms.iter().find(|r| {
            r.sessions
                .iter()
                .flat_map(|s| &s.panels)
                .flat_map(|p| &p.speakers)
                .flat_map(|s| &s.items)
                .any(|i| i.id == id)
        })?;
        let mut items = room
            .sessions
            .iter()
            .flat_map(|s| &s.panels)
            .flat_map(|p| &p.speakers)
            .flat_map(|s| &s.items);
        items.find(|i| i.id == id)?;
        items.next()
    }
}

impl Item {
    /// Controlla volume e punti di inizio e fine.
    pub fn check(&self) -> Result<()> {
        if !(0.0..=4.0).contains(&self.volume) {
            bail!("volume fra 0 e 4");
        }
        if let (Some(a), Some(b)) = (self.in_ms, self.out_ms)
            && b <= a
        {
            bail!("la fine deve venire dopo l'inizio");
        }
        if let Some(section) = &self.section {
            section.check()?;
        }
        Ok(())
    }
}

/// Elementi con un id.
trait HasId {
    fn id(&self) -> &str;
}

macro_rules! has_id {
    ($($t:ty),*) => {$(
        impl HasId for $t {
            fn id(&self) -> &str {
                &self.id
            }
        }
    )*};
}
has_id!(Room, Session, Panel, Speaker, Item, Media);

/// Toglie l'elemento `id` dalla prima lista che lo contiene.
fn take<'a, T: HasId + 'a>(lists: impl Iterator<Item = &'a mut Vec<T>>, id: &str) -> Option<T> {
    for list in lists {
        if let Some(i) = list.iter().position(|t| t.id() == id) {
            return Some(list.remove(i));
        }
    }
    None
}

fn insert<T>(list: &mut Vec<T>, index: usize, item: T) {
    list.insert(index.min(list.len()), item);
}

/// Trova per id, o per nome (maiuscole indifferenti) se il nome è unico.
fn find<'a, T: 'a>(
    items: impl Iterator<Item = &'a mut T>,
    key: &str,
    what: &str,
    id_name: impl Fn(&T) -> (&str, &str),
) -> Result<&'a mut T> {
    let mut items: Vec<_> = items.collect();
    if let Some(i) = items.iter().position(|t| id_name(t).0 == key) {
        return Ok(items.swap_remove(i));
    }
    items.retain(|t| id_name(t).1.eq_ignore_ascii_case(key));
    match items.len() {
        1 => Ok(items.remove(0)),
        0 => bail!("{what} «{key}» non c'è"),
        _ => {
            let ids: Vec<_> = items.iter().map(|t| id_name(t).0).collect();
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

/// Cartella con le miniature delle pagine di un deck: `<n>.jpg`, da 1.
pub fn pages_dir(dir: &Path, media_id: &str) -> PathBuf {
    dir.join(THUMBS_DIR).join(media_id)
}

/// Toglie le miniature di un media: la sua e quelle delle pagine.
pub fn remove_thumbs(dir: &Path, media_id: &str) {
    let _ = std::fs::remove_file(thumb_path(dir, media_id));
    let _ = std::fs::remove_dir_all(pages_dir(dir, media_id));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sala A/Mattina/Apertura/Mario Rossi con un contributo, e Sala B/mattina.
    fn sample() -> Project {
        let mut p = Project::new("Congresso", OutputFormat::default());
        p.add_room("Sala A");
        let b = p.add_room("Sala B");
        p.add_session("sala a", "Mattina").unwrap();
        p.add_session(&b, "mattina").unwrap();
        let first = p.rooms[0].sessions[0].id.clone();
        let panel = p
            .add_panel(&first, "Apertura", Some("09:30".parse().unwrap()), None)
            .unwrap();
        p.add_speaker(&panel, "Mario Rossi", Some("CEO".into()), None)
            .unwrap();
        p.add_item("Mario Rossi", "m1".into()).unwrap().volume = 0.5;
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
        let mut p = sample();
        let item = p.add_item("Mario Rossi", "m1".into()).unwrap();
        item.id = "i1".into();
        assert_eq!(
            serde_json::to_string(item).unwrap(),
            r#"{"id":"i1","media":"m1","volume":1.0,"end_action":"hold"}"#
        );
        let panel = &p.rooms[0].sessions[0].panels[0];
        assert!(
            serde_json::to_string(panel)
                .unwrap()
                .contains(r#""start":"09:30""#)
        );
    }

    #[test]
    fn cerca_per_id_o_nome() {
        let mut p = sample();
        let a = p.rooms[0].id.clone();
        assert_eq!(p.room_mut("sala a").unwrap().id, a);
        assert_eq!(p.room_mut(&a).unwrap().name, "Sala A");
        assert_eq!(p.speaker_mut("mario rossi").unwrap().items[0].volume, 0.5);
        assert_eq!(p.panel_mut("Apertura").unwrap().speakers.len(), 1);
        let err = p.session_mut("Mattina").unwrap_err().to_string();
        let ids: Vec<_> = p.sessions().map(|s| s.id.clone()).collect();
        assert!(ids.iter().all(|id| err.contains(id.as_str())), "{err}");
        assert!(p.room_mut("Sala C").is_err());
        assert!(p.add_session("Sala C", "Pomeriggio").is_err());
        assert!(p.is_used("m1") && !p.is_used("m2"));
    }

    #[test]
    fn id_nuovi_e_unici() {
        let p = sample();
        assert_eq!(p.ids().count(), 7);
        let a = p.new_id();
        assert_eq!(a.len(), 6);
        assert!(a.chars().all(|c| c.is_ascii_alphanumeric()));
        assert!(!p.ids().any(|i| i == a));
    }

    #[test]
    fn orari() {
        let t: TimeOfDay = "09:30".parse().unwrap();
        assert_eq!((t.hour, t.minute, t.to_string().as_str()), (9, 30, "09:30"));
        for bad in ["9:30", "24:00", "12:60", "12", "ab:cd", "+1:30"] {
            assert!(bad.parse::<TimeOfDay>().is_err(), "{bad}");
        }
        assert!(serde_json::from_str::<TimeOfDay>(r#""9.30""#).is_err());
    }

    #[test]
    fn rinomina_togli_sposta() {
        let mut p = sample();
        let a = p.rooms[0].id.clone();
        let b = p.rooms[1].id.clone();
        let mattina_a = p.rooms[0].sessions[0].id.clone();
        let panel = p.panels().next().unwrap().id.clone();
        let mario = p.speakers().next().unwrap().id.clone();
        let item = p.items().next().unwrap().id.clone();

        p.rename(&mario, " Mario Bianchi ").unwrap();
        assert_eq!(p.speakers().next().unwrap().name, "Mario Bianchi");
        assert!(p.rename(&mario, "  ").is_err());
        assert!(p.rename("nessuno", "x").is_err());

        // Secondo relatore con due contributi: l'ordine del rundown segue l'albero.
        let anna = p.add_speaker(&panel, "Anna", None, None).unwrap();
        let x = p.add_item(&anna, "m2".into()).unwrap().id.clone();
        let y = p.add_item(&anna, "m3".into()).unwrap().id.clone();
        assert_eq!(p.next_item(&item).unwrap().id, x);
        assert_eq!(p.next_item(&x).unwrap().id, y);
        assert!(p.next_item(&y).is_none());

        // Sposta y prima di tutto, sotto Mario.
        p.move_to(&y, &mario, 0).unwrap();
        assert_eq!(p.next_item(&y).unwrap().id, item);
        // Il panel va nella sessione della sala B; le sale si scambiano.
        let mattina_b = p.rooms[1].sessions[0].id.clone();
        p.move_to(&panel, &mattina_b, 9).unwrap();
        assert!(p.rooms[0].sessions[0].panels.is_empty());
        assert_eq!(p.rooms[1].sessions[0].panels[0].id, panel);
        p.move_to(&b, "", 0).unwrap();
        assert_eq!(
            (p.rooms[0].id.as_str(), p.rooms[1].id.as_str()),
            (b.as_str(), a.as_str())
        );
        assert!(p.move_to(&panel, "nessuna", 0).is_err());
        assert_eq!(
            p.panels().count(),
            1,
            "una destinazione sbagliata non perde niente"
        );

        // Togli: il media usato resta, la sessione se ne va con tutto il contenuto.
        p.media.push(Media {
            id: "m2".into(),
            file: "a.mp4".into(),
            source: String::new(),
            size: 1,
            info: None,
            preflight: Preflight::default(),
        });
        assert!(p.remove("m2").is_err(), "usato da x");
        assert_eq!(p.remove(&x).unwrap(), None);
        assert_eq!(p.remove("m2").unwrap().unwrap().file, "a.mp4");
        p.remove(&mattina_b).unwrap();
        assert_eq!(p.items().count(), 0);
        assert!(p.remove(&mattina_b).is_err());
        assert_eq!(p.rooms[1].sessions[0].id, mattina_a);
    }

    #[test]
    fn controllo_del_contributo() {
        let mut p = sample();
        let it = p.items().next().unwrap().id.clone();
        let item = p.item_mut(&it).unwrap();
        assert!(item.check().is_ok());
        item.in_ms = Some(500);
        item.out_ms = Some(500);
        assert!(item.check().is_err());
        item.out_ms = Some(900);
        item.volume = 5.0;
        assert!(item.check().is_err());
        assert!(p.item_mut("nessuno").is_err());
    }
}

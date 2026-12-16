//! Messaggi JSON del WebSocket.
//!
//! Client → server: `{"id": 1, "cmd": "cue", "item": "k3f9q2"}`. L'`id` lo sceglie il
//! client e torna nella risposta (`reply`); gli elementi del progetto si indicano con
//! `node`, `panel`, `speaker` o `item`, mai con `id`.
//!
//! Server → client: oggetti con `type`. Alla connessione arriva `snapshot`; poi `project`
//! (progetto intero a ogni modifica), `playback`, `ended`, `clip_error`, `levels` e le
//! `reply` ai propri comandi. Se un client resta indietro riceve un nuovo `snapshot`.

use playout_core::project::{Id, TimeOfDay};
use playout_core::section::Section;
use playout_core::{EndAction, Project};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Un comando con il suo id.
#[derive(Debug, Deserialize, TS)]
#[ts(export)]
pub struct Request {
    #[serde(default)]
    #[ts(type = "number")]
    pub id: u64,
    #[serde(flatten)]
    pub command: Command,
}

#[derive(Debug, Deserialize, TS)]
#[serde(tag = "cmd", rename_all = "snake_case")]
#[ts(export)]
pub enum Command {
    /// Prepara un contributo per il take.
    Cue {
        item: Id,
    },
    Take,
    Pause,
    Resume,
    Seek {
        #[ts(type = "number")]
        ms: u64,
    },
    Black,
    Stop,
    /// Slide in onda: avanti (`delta` > 0) o indietro; al primo e all'ultimo resta lì.
    Turn {
        delta: i32,
    },
    /// Slide in onda: va alla pagina `page`, da 1.
    Page {
        page: u32,
    },
    /// Volume della clip in onda (1 = invariato, massimo 4).
    Volume {
        volume: f64,
    },
    AddRoom {
        name: String,
    },
    AddSession {
        room: String,
        name: String,
    },
    AddPanel {
        session: String,
        name: String,
        #[ts(optional)]
        start: Option<TimeOfDay>,
        #[ts(optional)]
        moderator: Option<String>,
    },
    AddSpeaker {
        panel: String,
        name: String,
        #[ts(optional)]
        role: Option<String>,
        #[ts(optional)]
        organization: Option<String>,
    },
    /// Aggiunge alla libreria una pagina web (solo l'indirizzo, nessun file).
    AddWeb {
        url: String,
    },
    /// Aggiunge al relatore un contributo con un media della libreria.
    AddItem {
        speaker: String,
        media: Id,
    },
    /// Prepara il contributo dopo quello pronto o in onda (o il primo).
    Next,
    /// A fine clip prepara da solo il contributo successivo (senza mandarlo in onda).
    AutoNext {
        on: bool,
    },
    /// Rinomina sala, sessione, panel o relatore.
    Rename {
        node: Id,
        name: String,
    },
    SetPanel {
        panel: Id,
        start: Option<TimeOfDay>,
        moderator: Option<String>,
    },
    SetSpeaker {
        speaker: Id,
        role: Option<String>,
        organization: Option<String>,
    },
    /// Opzioni del contributo: valgono dal prossimo cue.
    SetItem {
        item: Id,
        #[ts(as = "Option<u32>")]
        in_ms: Option<u64>,
        #[ts(as = "Option<u32>")]
        out_ms: Option<u64>,
        looping: bool,
        volume: f64,
        end_action: EndAction,
        /// Solo per le pagine web: la parte da mostrare (`null` = pagina intera).
        section: Option<Section>,
    },
    /// Toglie un elemento con il suo contenuto, o un media non usato (anche dal disco).
    Remove {
        node: Id,
    },
    /// Sposta un elemento in `parent` alla posizione `index` (per le sale `parent` non conta).
    Move {
        node: Id,
        #[serde(default)]
        #[ts(optional, as = "Option<String>")]
        parent: Id,
        #[ts(type = "number")]
        index: usize,
    },
}

impl Command {
    /// Comandi che non aspettano quelli in coda (vedi `ws`): un cue lento non ferma il
    /// nero, lo stop e le slide in onda.
    pub(crate) fn is_fast(&self) -> bool {
        matches!(
            self,
            Command::Turn { .. } | Command::Page { .. } | Command::Black | Command::Stop
        )
    }

    /// Comandi che portano qualcosa in onda: un nero o uno stop arrivati dopo, mentre
    /// aspettano in coda, li annullano.
    pub(crate) fn is_on_air(&self) -> bool {
        matches!(self, Command::Take | Command::Resume)
    }
}

/// Pagina delle slide in onda, da 1.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct Slide {
    pub page: u32,
    pub pages: u32,
}

/// Stato della riproduzione.
#[derive(Debug, Clone, Default, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct Playback {
    /// Contributo in onda.
    pub on_air: Option<Id>,
    /// Contributo pronto per il take.
    pub cued: Option<Id>,
    #[ts(as = "Option<u32>")]
    pub position_ms: Option<u64>,
    #[ts(as = "Option<u32>")]
    pub duration_ms: Option<u64>,
    pub paused: bool,
    pub black: bool,
    /// Quello in onda si mette in pausa e si sposta a un punto: non vale per le slide.
    pub can_pause: bool,
    pub can_seek: bool,
    /// Le slide in onda, se quello in onda è un deck.
    pub slide: Option<Slide>,
    /// A fine clip si prepara da solo il contributo successivo.
    pub auto_next: bool,
}

/// Messaggio dal server.
#[derive(Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum Msg<'a> {
    Snapshot {
        #[ts(type = "number")]
        rev: u64,
        project: &'a Project,
        playback: &'a Playback,
    },
    Project {
        #[ts(type = "number")]
        rev: u64,
        project: &'a Project,
    },
    Playback(&'a Playback),
    /// Il contributo in onda è finito.
    Ended {
        item: Option<&'a str>,
    },
    /// Errore di un contributo in onda o pronto: è stato tolto. Arriva anche per una pagina
    /// di slide che non si disegna: allora il contributo resta, sulla pagina di prima.
    ClipError {
        item: Option<&'a str>,
        message: &'a str,
    },
    /// Livelli audio del program in dBFS (minimo -100).
    Levels {
        rms: Vec<f64>,
        peak: Vec<f64>,
    },
    Reply {
        #[ts(type = "number")]
        id: u64,
        ok: bool,
        /// Id dell'elemento creato.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        created: Option<Id>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        error: Option<String>,
    },
}

impl Msg<'_> {
    pub fn encode(&self) -> axum::extract::ws::Utf8Bytes {
        serde_json::to_string(self)
            .expect("i messaggi si serializzano sempre")
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comandi_delle_slide() {
        let read = |json| serde_json::from_str::<Request>(json).unwrap().command;
        let turn = read(r#"{"cmd":"turn","delta":-1}"#);
        assert!(matches!(turn, Command::Turn { delta: -1 }) && turn.is_fast());
        let page = read(r#"{"id":3,"cmd":"page","page":7}"#);
        assert!(matches!(page, Command::Page { page: 7 }) && page.is_fast());
        assert!(!read(r#"{"cmd":"next"}"#).is_fast());
        // Nero e stop sono veloci; take e ripresa si annullano se arrivano dopo.
        assert!(read(r#"{"cmd":"black"}"#).is_fast() && read(r#"{"cmd":"stop"}"#).is_fast());
        assert!(read(r#"{"cmd":"take"}"#).is_on_air() && read(r#"{"cmd":"resume"}"#).is_on_air());
        assert!(!read(r#"{"cmd":"take"}"#).is_fast() && !read(r#"{"cmd":"black"}"#).is_on_air());
    }
}

//! Messaggi JSON del WebSocket.
//!
//! Client → server: `{"id": 1, "cmd": "cue", "item": "k3f9q2"}`. L'`id` lo sceglie il
//! client e torna nella risposta (`reply`).
//!
//! Server → client: oggetti con `type`. Alla connessione arriva `snapshot`; poi `project`
//! (progetto intero a ogni modifica), `playback`, `ended`, `clip_error`, `levels` e le
//! `reply` ai propri comandi. Se un client resta indietro riceve un nuovo `snapshot`.

use playout_core::Project;
use playout_core::project::{Id, TimeOfDay};
use serde::{Deserialize, Serialize};

/// Un comando con il suo id.
#[derive(Debug, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub id: u64,
    #[serde(flatten)]
    pub command: Command,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// Prepara un contributo per il take.
    Cue {
        item: Id,
    },
    Take,
    Pause,
    Resume,
    Seek {
        ms: u64,
    },
    Black,
    Stop,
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
        start: Option<TimeOfDay>,
        moderator: Option<String>,
    },
    AddSpeaker {
        panel: String,
        name: String,
        role: Option<String>,
        organization: Option<String>,
    },
    /// Aggiunge al relatore un contributo con un media della libreria.
    AddItem {
        speaker: String,
        media: Id,
    },
}

/// Stato della riproduzione.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Playback {
    /// Contributo in onda.
    pub on_air: Option<Id>,
    /// Contributo pronto per il take.
    pub cued: Option<Id>,
    pub position_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub paused: bool,
    pub black: bool,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Msg<'a> {
    Snapshot {
        rev: u64,
        project: &'a Project,
        playback: &'a Playback,
    },
    Project {
        rev: u64,
        project: &'a Project,
    },
    Playback(&'a Playback),
    /// Il contributo in onda è finito.
    Ended {
        item: Option<&'a str>,
    },
    /// Errore di un contributo in onda o pronto: è stato tolto.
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
        id: u64,
        ok: bool,
        /// Id dell'elemento creato.
        #[serde(skip_serializing_if = "Option::is_none")]
        created: Option<Id>,
        #[serde(skip_serializing_if = "Option::is_none")]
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

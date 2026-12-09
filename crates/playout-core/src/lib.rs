//! Tipi condivisi da tutti i crate di Playout: configurazione, logging, progetto e regole
//! di preflight. Nessuna dipendenza da GStreamer.

pub mod config;
pub mod logging;
pub mod preflight;
pub mod project;

pub use config::Config;
pub use project::{EndAction, Project};

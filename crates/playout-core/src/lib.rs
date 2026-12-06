//! Tipi condivisi da tutti i crate di Playout: configurazione e logging.
//! Il modello dati (Evento → Sala → … → Contributo) arriva nella Fase 3.

pub mod config;
pub mod logging;

pub use config::Config;

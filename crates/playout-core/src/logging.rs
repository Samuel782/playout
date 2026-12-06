//! Inizializzazione di `tracing`. Il livello si regola con `RUST_LOG`
//! (es. `RUST_LOG=playout=debug`); di default `info`.

use tracing_subscriber::{EnvFilter, fmt};

/// Installa il subscriber globale. Chiamarla una volta sola, all'avvio del binario.
pub fn init() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    // `try_init` così test e binari che la chiamano due volte non vanno in panic.
    let _ = fmt().with_env_filter(filter).with_target(true).try_init();
}

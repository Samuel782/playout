//! Inizializzazione di `tracing`. Il livello si regola con `RUST_LOG`
//! (es. `RUST_LOG=playout=debug`); di default `info`.

use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::{EnvFilter, fmt};

/// Installa il subscriber globale. Chiamarla una volta sola, all'avvio del binario.
pub fn init() {
    // Le direttive non valide di RUST_LOG vengono scartate una per una, non tutte insieme.
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .from_env_lossy();
    // `try_init` così test e binari che la chiamano due volte non vanno in panic.
    let _ = fmt().with_env_filter(filter).with_target(true).try_init();
}

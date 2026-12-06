use std::path::PathBuf;

use clap::{Parser, Subcommand};
use playout_core::Config;

#[derive(Parser)]
#[command(
    name = "playout",
    version,
    about = "Playout: contributi puliti per OBS"
)]
struct Cli {
    /// File di configurazione (default: cartella di configurazione dell'utente).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Controlla l'ambiente: configurazione, GStreamer e plugin disponibili.
    Doctor,
}

fn main() -> anyhow::Result<()> {
    playout_core::logging::init();
    let cli = Cli::parse();

    let config_path = cli.config.or_else(Config::default_path);
    let config = match &config_path {
        Some(p) => Config::load(p)?,
        None => Config::default(),
    };

    match cli.command {
        Command::Doctor => doctor(config_path, &config),
    }
}

fn doctor(config_path: Option<PathBuf>, config: &Config) -> anyhow::Result<()> {
    match config_path {
        Some(p) => println!("Configurazione: {}", p.display()),
        None => println!("Configurazione: default (cartella utente non trovata)"),
    }
    let o = config.output;
    println!("Uscita:         {}x{} @ {} fps", o.width, o.height, o.fps);

    const FRAMES: u64 = 100;
    let report = playout_engine::health_check(FRAMES)?;
    println!("{}:  ok ({FRAMES} frame di test)", report.version);
    println!("Elementi:");
    for (name, found) in report.elements {
        println!("  {} {name}", if found { "✓" } else { "·" });
    }
    Ok(())
}

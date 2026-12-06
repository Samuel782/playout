mod run;

use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use playout_core::Config;
use playout_core::config::OutputFormat;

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
    /// Elenca gli schermi collegati.
    Screens,
    /// Manda in onda i file senza finestra e misura la fluidità (frame/s, buco massimo).
    Bench {
        /// Formato di uscita, es. 1080p50 o 2160p50 (default dalla configurazione).
        #[arg(long, value_parser = parse_format)]
        format: Option<OutputFormat>,
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Apre l'uscita fullscreen e legge i comandi dal terminale (`help` per l'elenco).
    Run {
        /// Schermo di uscita (numero da `playout screens`); default lo schermo principale.
        #[arg(long)]
        screen: Option<usize>,
        /// Finestra normale invece del fullscreen (per le prove).
        #[arg(long)]
        windowed: bool,
        /// Formato di uscita, es. 1080p50 o 2160p50 (default dalla configurazione).
        #[arg(long, value_parser = parse_format)]
        format: Option<OutputFormat>,
        /// Clip da preparare subito.
        file: Option<PathBuf>,
    },
}

/// `1080p50` → 1920x1080 @ 50. Solo formati 16:9.
fn parse_format(s: &str) -> anyhow::Result<OutputFormat> {
    let (h, fps) = s
        .split_once('p')
        .context("formato atteso come <altezza>p<fps>, es. 1080p50")?;
    let height: u32 = h.parse().context("altezza non valida")?;
    let fps: u32 = fps.parse().context("fps non validi")?;
    if height == 0 || height % 9 != 0 || !(1..=120).contains(&fps) {
        bail!("formato non valido: {s}");
    }
    Ok(OutputFormat {
        width: height / 9 * 16,
        height,
        fps,
    })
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
        Command::Screens => {
            run::screens();
            Ok(())
        }
        Command::Bench { format, files } => run::bench(format.unwrap_or(config.output), &files),
        Command::Run {
            screen,
            windowed,
            format,
            file,
        } => run::run(run::RunArgs {
            format: format.unwrap_or(config.output),
            screen,
            windowed,
            file,
        }),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formati() {
        let f = parse_format("2160p50").unwrap();
        assert_eq!((f.width, f.height, f.fps), (3840, 2160, 50));
        let f = parse_format("1080p25").unwrap();
        assert_eq!((f.width, f.height, f.fps), (1920, 1080, 25));
        assert!(parse_format("1080").is_err());
        assert!(parse_format("1000p50").is_err());
        assert!(parse_format("1080p0").is_err());
    }
}

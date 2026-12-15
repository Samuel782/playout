//! `playout project …`: crea un evento, aggiunge sale, sessioni, panel, relatori e
//! contributi, e mostra lo stato del preflight.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail};
use playout_core::config::OutputFormat;
use playout_core::preflight::{Level, MediaKind, Preflight};
use playout_core::project::{Media, Project, Speaker, TimeOfDay};
use playout_core::{Config, EndAction};

use crate::run::{fmt_time, parse_volume};

#[derive(clap::Args)]
pub struct ProjectArgs {
    /// Cartella del progetto.
    #[arg(
        short,
        long,
        global = true,
        default_value = ".",
        value_name = "CARTELLA"
    )]
    project: PathBuf,
    #[command(subcommand)]
    command: ProjectCommand,
}

#[derive(clap::Subcommand)]
enum ProjectCommand {
    /// Crea un progetto nuovo in una cartella vuota.
    New {
        dir: PathBuf,
        /// Nome dell'evento (default: nome della cartella).
        #[arg(long)]
        name: Option<String>,
        /// Formato di uscita, es. 1080p50 (default dalla configurazione).
        #[arg(long)]
        format: Option<OutputFormat>,
    },
    /// Aggiunge un elemento. Sale, sessioni, panel e relatori si indicano per id o per nome.
    #[command(subcommand)]
    Add(Add),
    /// Mostra l'evento ad albero con lo stato dei media.
    Show,
    /// Riverifica tutti i media (es. dopo un cambio di formato). Esce con errore se un
    /// media non va.
    Preflight,
}

#[derive(clap::Subcommand)]
enum Add {
    Sala {
        nome: String,
    },
    Sessione {
        sala: String,
        nome: String,
    },
    Panel {
        sessione: String,
        nome: String,
        /// Orario previsto, HH:MM.
        #[arg(long)]
        ora: Option<TimeOfDay>,
        #[arg(long)]
        moderatore: Option<String>,
    },
    Relatore {
        panel: String,
        nome: String,
        #[arg(long)]
        ruolo: Option<String>,
        #[arg(long)]
        org: Option<String>,
    },
    /// Copia i file nel progetto, li verifica e li aggiunge al relatore. Un indirizzo
    /// http(s):// si aggiunge come pagina web (senza file).
    Contributo {
        relatore: String,
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Volume (1 = invariato).
        #[arg(long, value_parser = parse_volume, default_value = "1")]
        vol: f64,
        /// Nero alla fine invece dell'ultimo frame.
        #[arg(long)]
        nero: bool,
        #[arg(long = "loop")]
        looping: bool,
    },
}

pub fn run(args: ProjectArgs, config: &Config) -> Result<()> {
    let dir = args.project.as_path();
    match args.command {
        ProjectCommand::New { dir, name, format } => {
            let name = name.unwrap_or_else(|| {
                dir.file_stem()
                    .map_or("Evento".into(), |s| s.to_string_lossy().into_owned())
            });
            let p = Project::create(&dir, &name, format.unwrap_or(config.output))?;
            println!("Creato «{}» in {} ({})", p.name, dir.display(), p.format);
            Ok(())
        }
        ProjectCommand::Add(Add::Contributo {
            relatore,
            files,
            vol,
            nero,
            looping,
        }) => {
            let mut p = Project::load(dir)?;
            p.speaker_mut(&relatore)?;
            for file in files {
                let text = file.to_string_lossy();
                let media = if playout_media::is_web_url(&text) {
                    playout_media::add_web(&mut p, &text)?
                } else {
                    playout_media::ingest(dir, &mut p, &file)?
                };
                let item = p.add_item(&relatore, media.clone())?;
                item.volume = vol;
                item.looping = looping;
                item.end_action = if nero {
                    EndAction::Black
                } else {
                    EndAction::Hold
                };
                // Salva a ogni file: una copia lunga interrotta non perde le precedenti.
                p.save(dir)?;
                print_media(p.media(&media).expect("appena aggiunto"), "");
            }
            Ok(())
        }
        ProjectCommand::Add(add) => {
            let mut p = Project::load(dir)?;
            let id = match add {
                Add::Sala { nome } => p.add_room(&nome),
                Add::Sessione { sala, nome } => p.add_session(&sala, &nome)?,
                Add::Panel {
                    sessione,
                    nome,
                    ora,
                    moderatore,
                } => p.add_panel(&sessione, &nome, ora, moderatore)?,
                Add::Relatore {
                    panel,
                    nome,
                    ruolo,
                    org,
                } => p.add_speaker(&panel, &nome, ruolo, org)?,
                Add::Contributo { .. } => unreachable!("gestito sopra"),
            };
            p.save(dir)?;
            println!("Aggiunto [{id}]");
            Ok(())
        }
        ProjectCommand::Show => {
            print_tree(&Project::load(dir)?);
            Ok(())
        }
        ProjectCommand::Preflight => {
            let mut p = Project::load(dir)?;
            playout_media::recheck(dir, &mut p);
            p.save(dir)?;
            p.media.iter().for_each(|m| print_media(m, ""));
            match p.count_status(Level::Error) {
                0 => Ok(()),
                n => bail!("{n} media in errore"),
            }
        }
    }
}

fn print_tree(p: &Project) {
    println!("{}  ({})", p.name, p.format);
    for r in &p.rooms {
        println!("└ {}  [{}]", r.name, r.id);
        for s in &r.sessions {
            println!("  └ {}  [{}]", s.name, s.id);
            for pa in &s.panels {
                let ora = pa.start.map(|t| format!("{t} ")).unwrap_or_default();
                let modr = pa.moderator.as_deref().map(|m| format!(" · mod. {m}"));
                let modr = modr.unwrap_or_default();
                println!("    └ {ora}{}{modr}  [{}]", pa.name, pa.id);
                pa.speakers.iter().for_each(|sp| print_speaker(p, sp));
            }
        }
    }
    let unused: Vec<&Media> = p.media.iter().filter(|m| !p.is_used(&m.id)).collect();
    if !unused.is_empty() {
        println!("Media non usati:");
        unused.iter().for_each(|m| print_media(m, "  "));
    }
    println!(
        "{} media: {} ok, {} avvisi, {} errori",
        p.media.len(),
        p.count_status(Level::Ok),
        p.count_status(Level::Warning),
        p.count_status(Level::Error)
    );
}

fn print_speaker(p: &Project, sp: &Speaker) {
    let sub = sp.subtitle().map(|s| format!(" ({s})")).unwrap_or_default();
    println!("      └ {}{sub}  [{}]", sp.name, sp.id);
    for i in &sp.items {
        match p.media(&i.media) {
            Some(m) => print_media(m, "        └ "),
            None => println!("        └ ✗ media {} mancante", i.media),
        }
    }
}

/// Una riga per il media, poi i problemi sotto.
fn print_media(m: &Media, indent: &str) {
    let name = m.url().unwrap_or(&m.file);
    let mut line = format!("{indent}{} {name}", symbol(&m.preflight));
    if let Some(info) = &m.info {
        if let Some(d) = info.duration_ms {
            line += &format!("  {}", fmt_time(Duration::from_millis(d)));
        }
        if let Some(n) = info.pages {
            line += &format!("  {n} pagine");
        }
        if let Some(v) = &info.video {
            line += &format!("  {}x{}", v.width, v.height);
            if info.kind == MediaKind::Video {
                line += &format!(" {}fps", v.fps_label());
            }
            line += &format!(" {}", v.codec);
        }
        if let Some(a) = &info.audio {
            line += &format!(", audio {}ch", a.channels);
        }
    }
    println!("{line}  [{}]", m.id);
    let pad = " ".repeat(indent.chars().count() + 2);
    for issue in &m.preflight.0 {
        println!("{pad}{}", issue.message);
    }
}

fn symbol(p: &Preflight) -> &'static str {
    match p.status() {
        Level::Ok => "✓",
        Level::Warning => "⚠",
        Level::Error => "✗",
    }
}

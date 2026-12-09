//! `playout project …`: crea un evento, aggiunge sale, sessioni, panel, relatori e
//! contributi, e mostra lo stato del preflight.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Result, bail};
use playout_core::config::OutputFormat;
use playout_core::preflight::{Level, Preflight};
use playout_core::project::{Item, Media, Panel, Project, Room, Session, Speaker};
use playout_core::{Config, EndAction};

use crate::parse_format;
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
        #[arg(long, value_parser = parse_format)]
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
        #[arg(long, value_parser = parse_hhmm)]
        ora: Option<String>,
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
    /// Copia i file nel progetto, li verifica e li aggiunge al relatore.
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
            println!(
                "Creato «{}» in {} ({})",
                p.name,
                dir.display(),
                fmt_format(&p.format)
            );
            Ok(())
        }
        ProjectCommand::Add(add) => {
            let mut p = Project::load(dir)?;
            add_to(dir, &mut p, add)
        }
        ProjectCommand::Show => {
            print_tree(&Project::load(dir)?);
            Ok(())
        }
        ProjectCommand::Preflight => {
            let mut p = Project::load(dir)?;
            let format = p.format;
            for m in &mut p.media {
                playout_media::analyze(dir, m, &format);
                print_media(m, "");
            }
            p.save(dir)?;
            let errors = p
                .media
                .iter()
                .filter(|m| m.preflight.status() == Level::Error);
            match errors.count() {
                0 => Ok(()),
                n => bail!("{n} media in errore"),
            }
        }
    }
}

fn add_to(dir: &Path, p: &mut Project, add: Add) -> Result<()> {
    let id = p.new_id();
    match add {
        Add::Sala { nome } => p.rooms.push(Room {
            id: id.clone(),
            name: nome,
            sessions: Vec::new(),
        }),
        Add::Sessione { sala, nome } => p.room_mut(&sala)?.sessions.push(Session {
            id: id.clone(),
            name: nome,
            panels: Vec::new(),
        }),
        Add::Panel {
            sessione,
            nome,
            ora,
            moderatore,
        } => p.session_mut(&sessione)?.panels.push(Panel {
            id: id.clone(),
            name: nome,
            start: ora,
            moderator: moderatore,
            speakers: Vec::new(),
        }),
        Add::Relatore {
            panel,
            nome,
            ruolo,
            org,
        } => p.panel_mut(&panel)?.speakers.push(Speaker {
            id: id.clone(),
            name: nome,
            role: ruolo,
            organization: org,
            items: Vec::new(),
        }),
        Add::Contributo {
            relatore,
            files,
            vol,
            nero,
            looping,
        } => {
            p.speaker_mut(&relatore)?;
            for file in files {
                let media = playout_media::ingest(dir, p, &file)?;
                let mut item = Item::new(p.new_id(), media.clone());
                item.volume = vol;
                item.looping = looping;
                if nero {
                    item.end_action = EndAction::Black;
                }
                p.speaker_mut(&relatore)?.items.push(item);
                // Salva a ogni file: una copia lunga interrotta non perde le precedenti.
                p.save(dir)?;
                print_media(p.media(&media).expect("appena aggiunto"), "");
            }
            return Ok(());
        }
    }
    p.save(dir)?;
    println!("Aggiunto [{id}]");
    Ok(())
}

fn print_tree(p: &Project) {
    println!("{}  ({})", p.name, fmt_format(&p.format));
    for r in &p.rooms {
        println!("└ {}  [{}]", r.name, r.id);
        for s in &r.sessions {
            println!("  └ {}  [{}]", s.name, s.id);
            for pa in &s.panels {
                let ora = pa
                    .start
                    .as_deref()
                    .map(|o| format!("{o} "))
                    .unwrap_or_default();
                let modr = pa
                    .moderator
                    .as_deref()
                    .map(|m| format!(" · mod. {m}"))
                    .unwrap_or_default();
                println!("    └ {ora}{}{modr}  [{}]", pa.name, pa.id);
                for sp in &pa.speakers {
                    let extra: Vec<&str> = [sp.role.as_deref(), sp.organization.as_deref()]
                        .into_iter()
                        .flatten()
                        .collect();
                    let extra = if extra.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", extra.join(", "))
                    };
                    println!("      └ {}{extra}  [{}]", sp.name, sp.id);
                    for i in &sp.items {
                        match p.media(&i.media) {
                            Some(m) => print_media(m, "        └ "),
                            None => println!("        └ ✗ media {} mancante", i.media),
                        }
                    }
                }
            }
        }
    }
    let unused: Vec<&Media> = p.media.iter().filter(|m| !is_used(p, &m.id)).collect();
    if !unused.is_empty() {
        println!("Media non usati:");
        for m in unused {
            print_media(m, "  ");
        }
    }
    let count = |l| p.media.iter().filter(|m| m.preflight.status() == l).count();
    println!(
        "{} media: {} ok, {} avvisi, {} errori",
        p.media.len(),
        count(Level::Ok),
        count(Level::Warning),
        count(Level::Error)
    );
}

fn is_used(p: &Project, media: &str) -> bool {
    p.rooms
        .iter()
        .flat_map(|r| &r.sessions)
        .flat_map(|s| &s.panels)
        .flat_map(|pa| &pa.speakers)
        .flat_map(|sp| &sp.items)
        .any(|i| i.media == media)
}

/// Una riga per il media, poi i problemi sotto.
fn print_media(m: &Media, indent: &str) {
    let mut line = format!("{indent}{} {}", symbol(&m.preflight), m.file);
    if let Some(info) = &m.info {
        if let Some(d) = info.duration_ms {
            line += &format!("  {}", fmt_time(Duration::from_millis(d)));
        }
        if let Some(v) = &info.video {
            line += &format!("  {}x{}", v.width, v.height);
            if info.duration_ms.is_some() {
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

fn fmt_format(f: &OutputFormat) -> String {
    format!("{}x{}p{}", f.width, f.height, f.fps)
}

fn parse_hhmm(s: &str) -> Result<String> {
    let ok = s.split_once(':').is_some_and(|(h, m)| {
        h.len() == 2
            && m.len() == 2
            && h.parse::<u8>().is_ok_and(|h| h < 24)
            && m.parse::<u8>().is_ok_and(|m| m < 60)
    });
    if !ok {
        bail!("orario atteso come HH:MM, es. 09:30");
    }
    Ok(s.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orari() {
        assert_eq!(parse_hhmm("09:30").unwrap(), "09:30");
        for bad in ["9:30", "24:00", "12:60", "12", "ab:cd"] {
            assert!(parse_hhmm(bad).is_err(), "{bad}");
        }
    }
}

//! `playout serve`: apre le uscite della sala e il server di controllo sul progetto.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use playout_core::{Config, Project};
use playout_server::{Preview, Server};
use tokio::sync::Notify;

use crate::run::{self, OutputArgs, WindowArgs};

#[derive(clap::Args)]
pub struct ServeArgs {
    /// Cartella del progetto.
    #[arg(short, long, default_value = ".", value_name = "CARTELLA")]
    project: PathBuf,
    /// Porta del server (default dalla configurazione).
    #[arg(long)]
    port: Option<u16>,
    /// Accetta connessioni dalla rete locale, non solo da questo computer.
    #[arg(long)]
    lan: bool,
    #[command(flatten)]
    window: WindowArgs,
    #[command(flatten)]
    outputs: OutputArgs,
}

pub fn serve(args: ServeArgs, config: &Config) -> Result<()> {
    let project = Project::load(&args.project)?;
    let format = project.format;
    let ip = if args.lan {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    };
    let addr = SocketAddr::new(ip, args.port.unwrap_or(config.server_port));
    // Si apre la porta subito, così un errore esce prima della finestra.
    let listener =
        std::net::TcpListener::bind(addr).with_context(|| format!("porta {addr} occupata?"))?;
    listener.set_nonblocking(true)?;

    let preview = Preview::new();
    let (program, events) = run::open(
        &args.window,
        &args.outputs,
        format,
        config,
        vec![preview.output()],
    )?;
    println!(
        "Progetto «{}»: uscita {format} → {}",
        project.name, program.labels
    );
    println!("Controllo: http://{addr}/  (Ctrl-C per uscire)");
    let server = Server::new(
        &args.project,
        project,
        program.channel.clone(),
        events,
        Some(preview),
    );

    // Il server gira su un altro thread: su macOS la finestra deve restare sul main thread.
    let stop = Arc::new(Notify::new());
    let server_stop = stop.clone();
    let proxy = program.event_loop.create_proxy();
    let thread = std::thread::spawn(move || {
        let result = tokio::runtime::Runtime::new()
            .context("avvio di tokio")
            .and_then(|rt| {
                let result = rt.block_on(async {
                    let listener = tokio::net::TcpListener::from_std(listener)?;
                    let stop = async {
                        tokio::select! {
                            _ = tokio::signal::ctrl_c() => {}
                            () = server_stop.notified() => {}
                        }
                    };
                    server.run(listener, stop).await
                });
                // Chiude anche le connessioni aperte e i comandi in corso.
                rt.shutdown_timeout(Duration::from_secs(2));
                Ok(result?)
            });
        if let Err(e) = result {
            eprintln!("! server: {e:#}");
        }
        let _ = proxy.send_event(());
    });

    let mut thread = Some(thread);
    program.run_loop(move || {
        // Prima si ferma il server, che usa il canale; poi si chiude il canale.
        stop.notify_one();
        if let Some(t) = thread.take() {
            let _ = t.join();
        }
    })
}

//! `playout serve`: apre le uscite della sala e il server di controllo sul progetto.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use playout_core::{Config, Project};
use playout_server::{Preview, Server};
use tokio::sync::Notify;

use crate::run::{self, OutputArgs, WindowArgs};
use crate::web::Ui;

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
    // Si apre la porta subito, così un errore esce prima della finestra.
    let listener = playout_server::bind(args.lan, args.port.unwrap_or(config.server_port), 1)?;
    let addr = listener.local_addr()?;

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
    server.set_web_host(program.web_host());

    // Il server gira su un altro thread: su macOS la finestra deve restare sul main thread.
    let stop = Arc::new(Notify::new());
    let server_stop = stop.clone();
    let proxy = program.event_loop.create_proxy();
    let stop_on = async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            () = server_stop.notified() => {}
        }
    };
    let thread = server.spawn(listener, stop_on, move || {
        let _ = proxy.send_event(Ui::Quit);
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

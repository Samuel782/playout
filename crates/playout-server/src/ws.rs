//! Un client WebSocket: snapshot alla connessione, poi eventi di tutti e risposte ai suoi
//! comandi.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::extract::State;
use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;

use crate::app::App;
use crate::protocol::{Command, Msg, Request};

pub(crate) async fn upgrade(State(app): State<Arc<App>>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(|socket| client(app, socket))
}

async fn client(app: Arc<App>, mut socket: WebSocket) {
    // Prima l'iscrizione, poi lo snapshot: così non si perde niente in mezzo.
    let mut events = app.events.subscribe();
    let (reply_tx, mut replies) = mpsc::unbounded_channel();
    let lanes = Lanes::new(&app, reply_tx);
    if socket.send(Message::Text(app.snapshot())).await.is_err() {
        return;
    }
    loop {
        let out = tokio::select! {
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(text))) => match serde_json::from_str::<Request>(&text) {
                    Ok(request) => {
                        lanes.dispatch(request);
                        continue;
                    }
                    Err(e) => invalid(&text, &e),
                },
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                Some(Ok(_)) => continue,
            },
            Some(reply) = replies.recv() => reply,
            event = events.recv() => match event {
                Ok(msg) => msg,
                Err(RecvError::Lagged(_)) => app.snapshot(),
                Err(RecvError::Closed) => break,
            },
        };
        if socket.send(Message::Text(out)).await.is_err() {
            break;
        }
    }
}

/// Le code dei comandi di un client. Quelli normali si eseguono in ordine, uno dopo l'altro,
/// su un task a parte: intanto gli eventi continuano ad arrivare. Nero, stop e cambi di
/// pagina ([`Command::is_fast`]) hanno la loro coda: un cue lento non li ferma.
struct Lanes {
    queue: mpsc::UnboundedSender<(Request, u64)>,
    fast: mpsc::UnboundedSender<(Request, u64)>,
    /// Cresce a ogni nero o stop: un take o una ripresa che aspettavano in coda da prima
    /// non partono più (il nero non deve sparire quando il cue lento finisce).
    cuts: Arc<AtomicU64>,
}

impl Lanes {
    /// I due task finiscono quando il client se ne va (le code si chiudono).
    fn new(app: &Arc<App>, replies: mpsc::UnboundedSender<Utf8Bytes>) -> Self {
        let (queue, requests) = mpsc::unbounded_channel();
        let (fast, fast_requests) = mpsc::unbounded_channel();
        let cuts = Arc::new(AtomicU64::new(0));
        tokio::spawn(work(app.clone(), requests, replies.clone(), cuts.clone()));
        tokio::spawn(work(app.clone(), fast_requests, replies, cuts.clone()));
        Self { queue, fast, cuts }
    }

    fn dispatch(&self, request: Request) {
        let cuts_at_arrival = self.cuts.load(Ordering::SeqCst);
        if request.command.is_fast() {
            if matches!(request.command, Command::Black | Command::Stop) {
                self.cuts.fetch_add(1, Ordering::SeqCst);
            }
            let _ = self.fast.send((request, cuts_at_arrival));
        } else {
            let _ = self.queue.send((request, cuts_at_arrival));
        }
    }
}

/// Risposta a un comando che non si legge. Ha l'id del comando, se c'è.
fn invalid(text: &str, e: &serde_json::Error) -> Utf8Bytes {
    let id = serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|v| v.get("id")?.as_u64())
        .unwrap_or(0);
    reply(id, Err(format!("comando non valido: {e}")))
}

/// Esegue i comandi di un client in ordine, su un thread a parte (possono bloccare).
async fn work(
    app: Arc<App>,
    mut requests: mpsc::UnboundedReceiver<(Request, u64)>,
    replies: mpsc::UnboundedSender<Utf8Bytes>,
    cuts: Arc<AtomicU64>,
) {
    while let Some((request, cuts_at_arrival)) = requests.recv().await {
        let app = app.clone();
        let id = request.id;
        let result =
            if request.command.is_on_air() && cuts.load(Ordering::SeqCst) != cuts_at_arrival {
                Err("annullato: dopo è arrivato un nero o uno stop".to_string())
            } else {
                tokio::task::spawn_blocking(move || app.execute(request.command))
                    .await
                    .map_err(|_| "comando interrotto".to_string())
                    .and_then(|r| r.map_err(|e| format!("{e:#}")))
            };
        if replies.send(reply(id, result)).is_err() {
            break;
        }
    }
}

fn reply(id: u64, result: Result<Option<String>, String>) -> Utf8Bytes {
    let (created, error) = match result {
        Ok(created) => (created, None),
        Err(e) => (None, Some(e)),
    };
    Msg::Reply {
        id,
        ok: error.is_none(),
        created,
        error,
    }
    .encode()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::testing::{Gate, app};

    /// Una risposta, con l'id e l'esito.
    async fn reply_of(
        replies: &mut mpsc::UnboundedReceiver<Utf8Bytes>,
        id: u64,
    ) -> serde_json::Value {
        let read = async {
            loop {
                let text = replies.recv().await.expect("risposte chiuse");
                let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                if v["type"] == "reply" && v["id"] == id {
                    return v;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(10), read)
            .await
            .unwrap_or_else(|_| panic!("non arriva la risposta {id}"))
    }

    fn request(json: serde_json::Value) -> Request {
        serde_json::from_value(json).unwrap()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn un_nero_annulla_il_take_rimasto_in_coda() {
        let (app, [a, b, _]) = app("annulla");
        let (tx, mut replies) = mpsc::unbounded_channel();
        let lanes = Lanes::new(&app, tx);
        lanes.dispatch(request(
            serde_json::json!({"id": 1, "cmd": "cue", "item": a}),
        ));
        lanes.dispatch(request(serde_json::json!({"id": 2, "cmd": "take"})));
        assert_eq!(reply_of(&mut replies, 2).await["ok"], true);

        // Un cue lento, un take che aspetta dietro di lui, poi il nero.
        let gate = Gate::closed();
        *app.cue_gate.lock().unwrap() = Some(gate.clone());
        lanes.dispatch(request(
            serde_json::json!({"id": 10, "cmd": "cue", "item": b}),
        ));
        tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.arrived()
        })
        .await
        .unwrap();
        lanes.dispatch(request(serde_json::json!({"id": 11, "cmd": "take"})));
        lanes.dispatch(request(serde_json::json!({"id": 12, "cmd": "black"})));
        // Il nero risponde mentre il cue è ancora fermo al cancello.
        assert_eq!(reply_of(&mut replies, 12).await["ok"], true);

        gate.open();
        assert_eq!(reply_of(&mut replies, 10).await["ok"], true);
        let take = reply_of(&mut replies, 11).await;
        assert_eq!(take["ok"], false, "{take}");
        assert!(
            take["error"].as_str().unwrap().contains("annullato"),
            "{take}"
        );
        let snapshot: serde_json::Value = serde_json::from_str(&app.snapshot()).unwrap();
        assert_eq!(snapshot["playback"]["black"], true, "il nero resta");
    }
}

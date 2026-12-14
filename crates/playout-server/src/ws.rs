//! Un client WebSocket: snapshot alla connessione, poi eventi di tutti e risposte ai suoi
//! comandi.

use std::sync::Arc;

use axum::extract::State;
use axum::extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;

use crate::app::App;
use crate::protocol::{Msg, Request};

pub(crate) async fn upgrade(State(app): State<Arc<App>>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(|socket| client(app, socket))
}

async fn client(app: Arc<App>, mut socket: WebSocket) {
    // Prima l'iscrizione, poi lo snapshot: così non si perde niente in mezzo.
    let mut events = app.events.subscribe();
    let (reply_tx, mut replies) = mpsc::unbounded_channel();
    // I comandi di un client si eseguono in ordine, uno dopo l'altro, su un task a parte:
    // intanto gli eventi continuano ad arrivare.
    let (queue, requests) = mpsc::unbounded_channel();
    // I cambi di pagina hanno la loro coda: un cue lento non li ferma.
    let (slide_queue, slide_requests) = mpsc::unbounded_channel();
    // Finiscono quando il client se ne va (le code si chiudono).
    tokio::spawn(work(app.clone(), requests, reply_tx.clone()));
    tokio::spawn(work(app.clone(), slide_requests, reply_tx));
    if socket.send(Message::Text(app.snapshot())).await.is_err() {
        return;
    }
    loop {
        let out = tokio::select! {
            msg = socket.recv() => match msg {
                Some(Ok(Message::Text(text))) => match serde_json::from_str::<Request>(&text) {
                    Ok(request) => {
                        let queue = if request.command.is_slide() {
                            &slide_queue
                        } else {
                            &queue
                        };
                        let _ = queue.send(request);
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
    mut requests: mpsc::UnboundedReceiver<Request>,
    replies: mpsc::UnboundedSender<Utf8Bytes>,
) {
    while let Some(request) = requests.recv().await {
        let app = app.clone();
        let id = request.id;
        let result = tokio::task::spawn_blocking(move || app.execute(request.command))
            .await
            .map_err(|_| "comando interrotto".to_string())
            .and_then(|r| r.map_err(|e| format!("{e:#}")));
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

//! Due client WebSocket sullo stesso server: vedono lo stesso stato e la stessa
//! riproduzione. L'uscita va in un probe, senza finestra.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use gstreamer as gst;
use gstreamer::prelude::*;
use playout_core::Project;
use playout_core::config::OutputFormat;
use playout_engine::{Channel, VideoProbe};
use playout_server::Server;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;

const FORMAT: OutputFormat = OutputFormat {
    width: 320,
    height: 180,
    fps: 25,
};

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

fn render(description: &str, out: &Path) {
    gst::init().unwrap();
    // Il percorso va come proprietà: nel testo della pipeline le `\` di Windows sono escape.
    let p = gst::parse::launch(&format!("{description} ! filesink name=out"))
        .unwrap()
        .downcast::<gst::Bin>()
        .unwrap();
    p.by_name("out").unwrap().set_property("location", out);
    p.set_state(gst::State::Playing).unwrap();
    let msg = p
        .bus()
        .unwrap()
        .timed_pop_filtered(
            gst::ClockTime::from_seconds(20),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        )
        .expect("timeout generando il media");
    assert!(matches!(msg.view(), gst::MessageView::Eos(_)), "{msg:?}");
    p.set_state(gst::State::Null).unwrap();
}

/// Progetto con Sala/Mattina/Apertura/Mario e un contributo di un secondo.
/// Restituisce la cartella, l'id del contributo e il file sorgente.
fn project() -> (PathBuf, String, PathBuf) {
    let root = std::env::temp_dir().join(format!("playout-server-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let clip = root.join("clip.avi");
    render(
        "videotestsrc num-buffers=25 ! video/x-raw,width=320,height=180,framerate=25/1 \
         ! jpegenc ! avimux",
        &clip,
    );
    let dir = root.join("evento.playout");
    let mut p = Project::create(&dir, "Prova", FORMAT).unwrap();
    let media = playout_media::ingest(&dir, &mut p, &clip).unwrap();
    p.add_room("Sala");
    p.add_session("Sala", "Mattina").unwrap();
    p.add_panel("Mattina", "Apertura", None, None).unwrap();
    p.add_speaker("Apertura", "Mario", None, None).unwrap();
    let item = p.add_item("Mario", media).unwrap().id.clone();
    p.save(&dir).unwrap();
    (dir, item, clip)
}

async fn connect(addr: &str) -> Ws {
    tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
        .await
        .unwrap()
        .0
}

async fn send(ws: &mut Ws, msg: Value) {
    ws.send(Message::text(msg.to_string())).await.unwrap();
}

/// Legge messaggi finché uno soddisfa `pred` (scarta gli altri).
async fn until(ws: &mut Ws, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
    let read = async {
        loop {
            let msg = ws.next().await.expect("connessione chiusa").unwrap();
            if let Message::Text(t) = msg {
                let v: Value = serde_json::from_str(&t).unwrap();
                if pred(&v) {
                    return v;
                }
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .unwrap_or_else(|_| panic!("non arriva: {what}"))
}

fn is(v: &Value, kind: &str) -> bool {
    v["type"] == kind
}

/// Richiesta HTTP minima, senza client HTTP: restituisce stato e corpo.
async fn http(addr: &str, method: &str, path: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(body).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let split = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let status = std::str::from_utf8(&out[9..12]).unwrap().parse().unwrap();
    (status, out[split + 4..].to_vec())
}

#[tokio::test(flavor = "multi_thread")]
async fn due_client_vedono_lo_stesso_stato() {
    let (dir, item, clip) = project();
    let (channel, events) =
        Channel::new(FORMAT, vec![Box::new(VideoProbe(Arc::new(|_| {})))]).expect("canale");
    channel.start().unwrap();
    let server = Server::new(&dir, Project::load(&dir).unwrap(), channel, events);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(server.run(listener, std::future::pending()));

    let mut a = connect(&addr).await;
    let mut b = connect(&addr).await;
    let sa = until(&mut a, "snapshot A", |v| is(v, "snapshot")).await;
    let sb = until(&mut b, "snapshot B", |v| is(v, "snapshot")).await;
    assert_eq!(sa, sb);
    assert_eq!(sa["project"]["name"], "Prova");

    // A prepara e manda in onda: B vede tutto.
    send(&mut a, json!({"id": 1, "cmd": "cue", "item": item})).await;
    for ws in [&mut a, &mut b] {
        until(ws, "cue", |v| {
            is(v, "playback") && v["cued"] == item.as_str()
        })
        .await;
    }
    send(&mut a, json!({"id": 2, "cmd": "take"})).await;
    for ws in [&mut a, &mut b] {
        let p = until(ws, "take", |v| {
            is(v, "playback") && v["on_air"] == item.as_str()
        })
        .await;
        assert_eq!(p["cued"], Value::Null);
        assert_eq!(p["duration_ms"], 1000);
    }
    for ws in [&mut a, &mut b] {
        let p = until(ws, "posizione", |v| {
            is(v, "playback") && v["position_ms"].as_u64().is_some_and(|p| p > 0)
        })
        .await;
        assert_eq!(p["on_air"], item.as_str());
    }
    for ws in [&mut a, &mut b] {
        until(ws, "fine", |v| is(v, "ended") && v["item"] == item.as_str()).await;
    }

    // B cambia il progetto: tutti e due ricevono la nuova revisione, solo B la risposta.
    send(
        &mut b,
        json!({"id": 7, "cmd": "add_room", "name": "Sala B"}),
    )
    .await;
    let p = until(&mut a, "progetto A", |v| is(v, "project")).await;
    assert_eq!(p["rev"], 1);
    let room = p["project"]["rooms"][1]["id"].clone();
    // B riceve progetto e risposta, in un ordine qualsiasi.
    let (mut project, mut reply) = (None, None);
    while project.is_none() || reply.is_none() {
        let v = until(&mut b, "progetto e risposta B", |v| {
            is(v, "project") || is(v, "reply")
        })
        .await;
        if is(&v, "project") {
            project = Some(v)
        } else {
            reply = Some(v)
        }
    }
    assert_eq!(project.unwrap(), p);
    let reply = reply.unwrap();
    assert_eq!(
        (&reply["id"], &reply["ok"], &reply["created"]),
        (&json!(7), &json!(true), &room)
    );
    assert_eq!(
        Project::load(&dir).unwrap().rooms.len(),
        2,
        "salvato su disco"
    );

    // Errori: risposta con il messaggio, nessuna modifica.
    send(&mut a, json!({"id": 8, "cmd": "cue", "item": "nessuno"})).await;
    let r = until(&mut a, "errore", |v| is(v, "reply")).await;
    assert_eq!(r["ok"], false);
    assert!(r["error"].as_str().unwrap().contains("non c'è"), "{r}");
    send(&mut a, json!({"id": 9, "cmd": "boh"})).await;
    let r = until(&mut a, "comando sconosciuto", |v| is(v, "reply")).await;
    assert_eq!(
        (r["id"].as_u64(), r["ok"].as_bool()),
        (Some(9), Some(false))
    );

    // Upload: lo stesso file non si copia due volte; uno nuovo arriva a tutti.
    let bytes = std::fs::read(&clip).unwrap();
    let (code, body) = http(&addr, "POST", "/media?name=copia.avi", &bytes).await;
    assert_eq!(code, 200, "{}", String::from_utf8_lossy(&body));
    let media: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(media["media"], sa["project"]["media"][0]["id"]);

    let image = dir.parent().unwrap().join("slide.png");
    render(
        "videotestsrc num-buffers=1 ! video/x-raw,width=320,height=180 ! pngenc",
        &image,
    );
    let bytes = std::fs::read(&image).unwrap();
    let (code, body) = http(&addr, "POST", "/media?name=..%2Fslide.png", &bytes).await;
    assert_eq!(code, 200, "{}", String::from_utf8_lossy(&body));
    let id = serde_json::from_slice::<Value>(&body).unwrap()["media"]
        .as_str()
        .unwrap()
        .to_owned();
    for ws in [&mut a, &mut b] {
        until(ws, "media nuovo", |v| {
            is(v, "project") && v["project"]["media"][1]["id"] == id.as_str()
        })
        .await;
    }
    let p = Project::load(&dir).unwrap();
    assert_eq!(
        p.media[1].file, "slide.png",
        "solo il nome, niente cartelle"
    );
    let leftovers: Vec<_> = std::fs::read_dir(dir.join("media"))
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".part"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    let (code, jpeg) = http(&addr, "GET", &format!("/thumbs/{id}.jpg"), b"").await;
    assert_eq!(code, 200);
    assert!(jpeg.starts_with(&[0xff, 0xd8]));
    let (code, _) = http(&addr, "GET", "/thumbs/..%2Fproject.json", b"").await;
    assert_eq!(code, 404);
}

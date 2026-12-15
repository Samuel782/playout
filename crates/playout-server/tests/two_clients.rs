//! Due client WebSocket sullo stesso server: vedono lo stesso stato e la stessa
//! riproduzione. L'uscita va in un probe, senza finestra.

#[path = "../../playout-media/tests/common/pdf.rs"]
mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use gstreamer as gst;
use gstreamer::prelude::*;
use playout_core::Project;
use playout_core::config::OutputFormat;
use playout_engine::{Channel, VideoProbe};
use playout_server::{Preview, Server};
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
fn project(name: &str) -> (PathBuf, String, PathBuf) {
    let root = std::env::temp_dir().join(format!("playout-{name}-{}", std::process::id()));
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
    let (dir, item, clip) = project("server");
    let (channel, events) =
        Channel::new(FORMAT, vec![Box::new(VideoProbe(Arc::new(|_| {})))]).expect("canale");
    channel.start().unwrap();
    let server = Server::new(&dir, Project::load(&dir).unwrap(), channel, events, None);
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

/// Avvia il server sul progetto, con l'anteprima del program. Restituisce l'indirizzo.
async fn start(dir: &Path) -> String {
    let preview = Preview::new();
    let outputs = vec![
        Box::new(VideoProbe(Arc::new(|_| {}))) as _,
        preview.output(),
    ];
    let (channel, events) = Channel::new(FORMAT, outputs).expect("canale");
    channel.start().unwrap();
    let project = Project::load(dir).unwrap();
    let server = Server::new(dir, project, channel, events, Some(preview));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    tokio::spawn(server.run(listener, std::future::pending()));
    addr
}

/// Manda un comando e aspetta la sua risposta.
async fn call(ws: &mut Ws, id: u64, mut cmd: Value) -> Value {
    cmd["id"] = id.into();
    send(ws, cmd).await;
    until(ws, "risposta", |v| is(v, "reply") && v["id"] == id).await
}

async fn ok(ws: &mut Ws, id: u64, cmd: Value) -> Value {
    let r = call(ws, id, cmd).await;
    assert_eq!(r["ok"], true, "{r}");
    r
}

async fn refused(ws: &mut Ws, id: u64, cmd: Value) -> String {
    let r = call(ws, id, cmd).await;
    assert_eq!(r["ok"], false, "{r}");
    r["error"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn rundown_next_e_modifiche() {
    let (dir, first, _) = project("rundown");
    let p = Project::load(&dir).unwrap();
    let mario = p.speakers().next().unwrap().id.clone();
    let media = p.media[0].id.clone();
    drop(p);
    let addr = start(&dir).await;
    let mut ws = connect(&addr).await;

    // I comandi di un client vanno in ordine, anche mandati tutti insieme.
    for (i, name) in ["A", "B", "C"].iter().enumerate() {
        send(
            &mut ws,
            json!({"id": 100 + i, "cmd": "add_room", "name": name}),
        )
        .await;
    }
    until(&mut ws, "ultima sala", |v| is(v, "reply") && v["id"] == 102).await;
    let p = Project::load(&dir).unwrap();
    let names: Vec<_> = p.rooms.iter().skip(1).map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["A", "B", "C"]);
    for r in &p.rooms[1..] {
        ok(&mut ws, 200, json!({"cmd": "remove", "node": r.id})).await;
    }

    // Secondo contributo: pezzo di 400 ms in nero alla fine.
    let second = ok(
        &mut ws,
        1,
        json!({"cmd": "add_item", "speaker": mario, "media": media}),
    )
    .await["created"]
        .as_str()
        .unwrap()
        .to_owned();
    let set = json!({"cmd": "set_item", "item": second, "in_ms": 200, "out_ms": 600,
        "looping": false, "volume": 0.5, "end_action": "black"});
    ok(&mut ws, 2, set).await;
    let bad = json!({"cmd": "set_item", "item": second, "in_ms": 600, "out_ms": 600,
        "looping": false, "volume": 1.0, "end_action": "hold"});
    assert!(refused(&mut ws, 3, bad).await.contains("dopo l'inizio"));

    // NEXT senza niente: il primo. Poi take, NEXT: il secondo, con la sua durata.
    ok(&mut ws, 4, json!({"cmd": "next"})).await;
    ok(&mut ws, 5, json!({"cmd": "take"})).await;
    until(&mut ws, "primo in onda", |v| {
        is(v, "playback") && v["on_air"] == first.as_str()
    })
    .await;
    ok(&mut ws, 6, json!({"cmd": "next"})).await;
    let pb = until(&mut ws, "secondo pronto", |v| {
        is(v, "playback") && v["cued"] == second.as_str()
    })
    .await;
    assert_eq!(pb["on_air"], first.as_str());
    assert!(
        refused(&mut ws, 7, json!({"cmd": "next"}))
            .await
            .contains("fine del rundown")
    );

    // In onda e pronto non si tolgono né si spostano; il resto sì.
    let e = refused(&mut ws, 8, json!({"cmd": "remove", "node": first})).await;
    assert!(e.contains("in onda"), "{e}");
    let e = refused(
        &mut ws,
        9,
        json!({"cmd": "move", "node": second, "parent": mario, "index": 0}),
    )
    .await;
    assert!(e.contains("in onda o pronto"), "{e}");
    let e = refused(&mut ws, 10, json!({"cmd": "remove", "node": media})).await;
    assert!(e.contains("usato"), "{e}");
    ok(
        &mut ws,
        11,
        json!({"cmd": "rename", "node": mario, "name": "Mario Verdi"}),
    )
    .await;
    let room =
        ok(&mut ws, 12, json!({"cmd": "add_room", "name": "Vuota"})).await["created"].clone();
    ok(
        &mut ws,
        13,
        json!({"cmd": "move", "node": room, "index": 0}),
    )
    .await;
    ok(&mut ws, 14, json!({"cmd": "remove", "node": room})).await;
    let p = Project::load(&dir).unwrap();
    assert_eq!(p.rooms.len(), 1);
    assert_eq!(p.speakers().next().unwrap().name, "Mario Verdi");
    let item = p.item(&second).unwrap();
    assert_eq!(
        (item.in_ms, item.out_ms, item.volume),
        (Some(200), Some(600), 0.5)
    );

    // Take del secondo: dura 400 ms e finisce in nero. Con auto_next non c'è un successivo.
    ok(&mut ws, 15, json!({"cmd": "auto_next", "on": true})).await;
    ok(&mut ws, 16, json!({"cmd": "take"})).await;
    let pb = until(&mut ws, "secondo in onda", |v| {
        is(v, "playback") && v["on_air"] == second.as_str()
    })
    .await;
    assert_eq!(
        (pb["duration_ms"].as_u64(), pb["auto_next"].as_bool()),
        (Some(400), Some(true))
    );
    until(&mut ws, "fine", |v| {
        is(v, "ended") && v["item"] == second.as_str()
    })
    .await;
    until(&mut ws, "nero", |v| is(v, "playback") && v["black"] == true).await;

    // Anteprima del program: JPEG singolo e flusso MJPEG.
    let (code, jpeg) = http(&addr, "GET", "/program.jpg", b"").await;
    assert_eq!(code, 200);
    assert!(jpeg.starts_with(&[0xff, 0xd8]));
    let mut s = TcpStream::connect(&addr).await.unwrap();
    s.write_all(format!("GET /program.mjpg HTTP/1.1\r\nHost: {addr}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut buf = vec![0; 64 * 1024];
    let mut got = Vec::new();
    while got.windows(7).filter(|w| w == b"--frame").count() < 2 {
        let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut buf))
            .await
            .expect("frame MJPEG")
            .unwrap();
        got.extend_from_slice(&buf[..n]);
    }
    let text = String::from_utf8_lossy(&got);
    assert!(
        text.contains("multipart/x-mixed-replace; boundary=frame"),
        "{text:.200}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn slide_dal_server() {
    let (dir, _, source) = project("slide");
    let deck = source.with_file_name("deck.pdf");
    common::pdf(&deck, 3, 1600, 900);
    let mut p = Project::load(&dir).unwrap();
    let media = playout_media::ingest(&dir, &mut p, &deck).unwrap();
    let mario = p.speakers().next().unwrap().id.clone();
    let item = p.add_item(&mario, media.clone()).unwrap().id.clone();
    p.save(&dir).unwrap();
    drop(p);
    let addr = start(&dir).await;
    let mut ws = connect(&addr).await;

    refused(&mut ws, 1, json!({"cmd": "turn", "delta": 1})).await;
    ok(&mut ws, 2, json!({"cmd": "cue", "item": item})).await;
    ok(&mut ws, 3, json!({"cmd": "take"})).await;
    let mut other = connect(&addr).await;
    let s = until(&mut other, "snapshot", |v| is(v, "snapshot")).await;
    assert_eq!(s["playback"]["slide"], json!({"page": 1, "pages": 3}));
    assert_eq!(
        s["playback"]["can_pause"], false,
        "le slide non si mettono in pausa"
    );
    assert_eq!(s["playback"]["can_seek"], false);

    let page = |n: u64| move |v: &Value| is(v, "playback") && v["slide"]["page"] == n;
    ok(&mut ws, 4, json!({"cmd": "turn", "delta": 1})).await;
    until(&mut other, "avanti", page(2)).await;
    ok(&mut ws, 5, json!({"cmd": "page", "page": 3})).await;
    until(&mut other, "salto", page(3)).await;
    ok(&mut ws, 6, json!({"cmd": "turn", "delta": -5})).await;
    until(&mut other, "non oltre la prima", page(1)).await;
    refused(&mut ws, 7, json!({"cmd": "page", "page": 0})).await;
    refused(&mut ws, 8, json!({"cmd": "page", "page": 4})).await;

    for n in 1..=3 {
        let (code, jpeg) = http(&addr, "GET", &format!("/pages/{media}/{n}.jpg"), b"").await;
        assert_eq!(code, 200, "pagina {n}");
        assert!(jpeg.starts_with(&[0xff, 0xd8]));
    }
    let (code, _) = http(&addr, "GET", &format!("/pages/{media}/4.jpg"), b"").await;
    assert_eq!(code, 404);

    ok(&mut ws, 9, json!({"cmd": "stop"})).await;
    until(&mut other, "senza slide", |v| {
        is(v, "playback") && v["slide"].is_null() && v["on_air"].is_null()
    })
    .await;
    ok(&mut ws, 10, json!({"cmd": "remove", "node": item})).await;
    ok(&mut ws, 11, json!({"cmd": "remove", "node": media})).await;
    assert!(!playout_core::project::pages_dir(&dir, &media).exists());
}

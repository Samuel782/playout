# Playout

Playout di contributi (video, slide, immagini, pagine web) per conferenze, pensato per OBS.
Design e fasi di sviluppo in [ROADMAP.md](ROADMAP.md).

## Requisiti

- Rust stabile (edition 2024).
- GStreamer 1.24+ con i file di sviluppo:
  - macOS: `brew install gstreamer`
  - Windows: installer MSVC x86_64 da gstreamer.freedesktop.org (installazione completa),
    più `pkg-config` (es. `choco install pkgconfiglite`).

## Comandi

```bash
cargo test --workspace                     # test (motore senza finestra, con media generati)
cargo run -p playout-cli -- doctor         # controlla GStreamer e plugin
cargo run -p playout-cli -- screens        # elenca gli schermi
cargo run --release -p playout-cli -- run --screen 1 --format 1080p50
cargo run --release -p playout-cli -- run --ndi --audio-device "MOTU" --audio-channels 3,4
cargo run --release -p playout-cli -- audio-devices   # schede audio di uscita
cargo run --release -p playout-cli -- bench --format 2160p50 [--ndi] testmedia/*
cargo run -p playout-web --example webcap  # prova webview + cattura (Fase 0)
scripts/make-test-media.sh                 # clip di prova in testmedia/ (solo macOS)
```

`run` apre l'uscita fullscreen sullo schermo scelto (`--windowed` per una finestra,
`--no-window` per nessuna) e legge i comandi dal terminale: `load <file> [black] [vol=0.8]`,
`play`, `pause`, `seek 1:30`, `black`, `stop`, `vol`, `master`, `vu`, `status`, `stats`,
`quit`. `load` prepara la clip, `play` la manda in onda con un taglio; alla fine resta
l'ultimo frame, oppure nero con `load <file> black`. Con un PDF, `load` e `play` partono dalla
prima slide; poi `next`, `prev`, `page <n>`.

Uscite: l'audio va sulla scheda di default (`--audio-device`, `--audio-channels L,R`,
`--audio-offset ms` per allinearla, `--no-audio` per toglierla). `--ndi` (o `--ndi=nome`) aggiunge
una sorgente NDI con video e audio; serve il runtime NDI (NDI Tools), `doctor` dice se c'è.
Gli stessi valori si mettono nella configurazione:

```toml
[ndi]
enabled = true
name = "Playout"

[audio]
device = "MOTU"
channels = [3, 4]
offset_ms = 0
```

`bench` manda in onda i file senza finestra e misura i frame al secondo della clip e il
buco più lungo fra due frame. Di un PDF misura quanto passa da un cambio di slide al frame
nuovo in uscita.

`webcap` accetta `--url`, `--placement visible|offscreen|behind|covered|transparent`,
`--seconds`, `--snapshot frame.ppm`. Su macOS chiede i permessi *Registrazione schermo* e
*Registrazione audio di sistema* all'app da cui lo lanci (Terminale, IDE…).

## Progetto dell'evento

Un evento è una cartella (`evento.playout/`) con `project.json`, le copie dei media in
`media/` e le miniature in `thumbs/`. Si crea e si riempie da riga di comando, dentro la
cartella o con `-p cartella`:

```bash
playout project new evento.playout --name "Congresso 2026" --format 1080p50
cd evento.playout
playout project add sala "Sala A"
playout project add sessione "Sala A" Mattina
playout project add panel Mattina Apertura --ora 09:30 --moderatore "Anna Bianchi"
playout project add relatore Apertura "Mario Rossi" --ruolo CEO --org ACME
playout project add contributo "Mario Rossi" clip.mp4 slide.png [--nero] [--vol 0.8] [--loop]
playout project show        # albero con lo stato dei media: ✓ ok, ⚠ avviso, ✗ errore
playout project preflight   # riverifica tutto; esce con errore se un media non va
```

Sale, sessioni, panel e relatori si indicano per nome o per id (quello fra `[ ]` in `show`).
Un PDF diventa un contributo di slide (PPTX e Keynote per ora vanno esportati in PDF).
`add contributo` copia il file nel progetto (una volta sola anche se usato più volte), legge
le info, fa la miniatura decodificando un frame e controlla il file rispetto al formato
d'uscita: risoluzione, proporzioni, frame rate, VFR, interlacciato, audio assente o mono.

## Server di controllo

`playout serve` apre le uscite della sala (come `run`, nel formato del progetto) e un server
che tiene lo stato: tutti i client collegati vedono lo stesso progetto e la stessa
riproduzione.

```bash
playout serve -p evento.playout [--windowed | --no-window] [--ndi] [--port 7480] [--lan]
```

- `http://127.0.0.1:7480/`: la UI operatore (vedi sotto). `/debug`: la pagina di prova
  della Fase 4.
- `ws://…/ws`: WebSocket. Alla connessione arriva `snapshot`; poi `project` a ogni modifica,
  `playback` (4 volte al secondo mentre va), `ended`, `clip_error`, `levels`. I comandi sono
  `{"id": 1, "cmd": "cue", "item": "<id>"}` (anche `take`, `next`, `auto_next`, `pause`,
  `resume`, `seek` con `ms`, `black`, `stop`, `volume`, gli `add_*`, `rename`, `set_panel`,
  `set_speaker`, `set_item`, `remove`, `move`; per le slide in onda `turn` con `delta` e
  `page` con `page`, da 1) e tornano con una `reply`, nell'ordine in cui sono partiti. I
  cambi di pagina hanno una coda loro: non aspettano un cue lento. Formato completo in `crates/playout-server/src/protocol.rs`; i tipi
  TypeScript sono generati in `web/src/lib/types` (ts-rs, dai test).
- `POST /media?name=clip.mp4` con il file come corpo: lo aggiunge alla libreria.
- `GET /thumbs/<id>.jpg`: miniatura di un media.
- `GET /pages/<id>/<n>.jpg`: miniatura della pagina `n` di un PDF.
- `GET /program.jpg`, `/program.mjpg`: anteprima del program (480 px, 10 fps).

Di default ascolta solo su questo computer; `--lan` lo apre alla rete locale (per ora senza
password: la Fase 10 aggiunge i ruoli). La porta di default è `server_port` della
configurazione.

## UI operatore

Svelte 5 in `web/`, servita dal server (compilata dentro il binario se `web/dist` esiste
al momento della build).

```bash
cd web && npm ci && npm run build      # poi ricompila playout
npm run dev                            # sviluppo: Vite su :5173, proxy verso :7480
```

Rundown ad albero con drag & drop (anche di file dal computer), libreria, preview e program,
timer trascorso/rimanente, ispettore (in/out, loop, volume, fine). Con un PDF in onda sotto
i monitor compare la griglia delle slide (clic per saltare). Tastiera: Spazio TAKE, N NEXT,
P pausa, B nero, Esc STOP, frecce su/giù per muoversi nel rundown, Invio per il cue,
←/→ e PagSu/PagGiù per le slide. Un progetto con PDF importati prima delle miniature per
pagina le crea con `playout project preflight`.

## App desktop

`apps/playout-desktop` (Tauri 2): una pagina iniziale per scegliere o creare il progetto e
le uscite (schermo, NDI, rete), poi canale e server dentro l'app e la UI operatore nella
finestra. L'uscita è una finestra nativa senza webview.

```bash
cd web && npm run dev &                 # in debug l'app carica la UI da Vite
cargo run -p playout-desktop
cargo tauri build                       # pacchetto (serve tauri-cli)
```

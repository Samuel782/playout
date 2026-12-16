# Playout — Roadmap

Software di playout per conferenze: trasmette in modo pulito contributi video, slide e immagini
verso OBS (e ATEM), organizzati per **sale → panel → relatori**, con più operatori, clicker,
monitor di confidenza e grafiche.

## Requisiti fissati

| Area | Decisione |
|---|---|
| Linguaggio | Rust (backend/motore), TypeScript solo per la UI web |
| Piattaforme | macOS e Windows |
| Formati | 1080p (25/50/29.97/59.94) e **4K UHD** |
| Uscite video | NDI (con alpha), fullscreen su monitor/HDMI; poi Syphon/Spout e DeckLink |
| Audio | **Entrambi**: incorporato nell'NDI **e** su scheda audio fisica, con routing dei canali |
| Controllo OBS | obs-websocket v5 (cambio scena, tally, azioni di fine contributo) |
| Operatori | **Più operatori** in contemporanea, con ruoli |
| Relatore | **Clicker** + **monitor di confidenza** |
| Grafiche | Lower third e grafiche con alpha, generati dai dati di panel e relatori |
| Web | Pagine web pulite (anche **solo una sezione**), YouTube/Vimeo senza controlli |

## Architettura

```
┌──────────────────────────── Macchina di playout (una per sala) ─────────────────────────────┐
│                                                                                              │
│  playout-server (axum: HTTP + WebSocket) ── stato autoritativo, comandi, eventi              │
│        │                                                                                     │
│        ├── playout-core      modello dati, comandi, cue/rundown, persistenza progetto        │
│        ├── playout-engine    GStreamer: decodifica, compositor, mixer audio                  │
│        │       └── outputs:  Fullscreen · NDI (ndisink) · Audio device · [Syphon/Spout/DL]   │
│        ├── playout-media     probe/preflight, miniature, PDF→immagini, conversione PPTX/Key  │
│        ├── playout-web       webview di sistema + cattura: pagine, sezioni, YouTube          │
│        ├── playout-gfx       render delle grafiche (alpha) da template + dati                │
│        └── playout-obs       client obs-websocket (obws): scene, tally, stato                │
│                                                                                              │
└───────────────▲─────────────────────▲──────────────────────────▲────────────────────────────┘
                │ WebSocket           │ WebSocket                │ WebSocket
     UI operatore (Tauri)    UI web nel browser         Monitor di confidenza (pagina web
     regia / contenuti       (secondo operatore,        sul PC del leggio, cattura anche
                             tablet)                    i tasti del clicker)
```

Principi:
- **Motore headless e separato dalla UI.** Se la UI va in crash, l'uscita in onda continua.
- **Un solo stato autoritativo** sul server: i client mandano comandi e ricevono eventi o
  snapshot. In questo modo più operatori vedono sempre la stessa cosa.
- **Uscite come plugin** dietro un trait comune: si aggiungono senza toccare il motore.
- **Cartella progetto portabile**: `progetto.playout/` contiene `project.json`,
  `media/`, `thumbs/` e `cache/`.

### Struttura del workspace Cargo

```
crates/
  playout-core/      # tipi di dominio, comandi, stato, persistenza (nessuna dipendenza GStreamer)
  playout-engine/    # pipeline GStreamer, output, audio
  playout-media/     # ingest: Discoverer, miniature, preflight; poi pdfium, conversioni
  playout-web/       # webview di sistema (wry) + cattura finestra, sezioni, pulizia, YouTube/Vimeo
  playout-gfx/       # renderer grafiche (da fare, Fase 11)
  playout-obs/       # integrazione OBS (da fare, Fase 9)
  playout-server/    # API HTTP/WS, stato condiviso; poi sessioni operatori e ruoli
apps/
  playout-desktop/   # app Tauri (avvia il server in-process + UI)
  playout-cli/       # tool di test/headless (utile per lo sviluppo del motore)
web/                 # frontend (Svelte + TypeScript): UI operatore + monitor di confidenza
```

### Modello dati

```
Evento
 └─ Sala                         (= una macchina/istanza di playout, con le sue uscite)
     └─ Sessione                 (es. "Mattina")
         └─ Panel / Intervento   (orario previsto, moderatore)
             └─ Relatore         (nome, ruolo, organizzazione → usati dalle grafiche)
                 └─ Contributo   (Video | Deck di slide | Immagine | Pagina web | YouTube/Vimeo | Grafica)
                      impostazioni: in/out, loop, volume, azione di fine
                      (ultimo frame / nero / successivo / scena OBS X), stato preflight
```

## Scelte tecniche chiave

- **GStreamer** (`gstreamer-rs`) come motore: decodifica hardware (VideoToolbox su Mac,
  D3D11/D3D12 su Windows), compositor, mixer audio e playback frame-accurate.
- **NDI** tramite `ndisink` di `gst-plugins-rs`: carica il runtime NDI a runtime, quindi non
  linkiamo l'SDK. L'utente installa NDI Tools/Runtime. Nota 4K: NDI full bandwidth in UHD
  richiede ~250 Mbit/s, quindi rete a 1 GbE dedicata o superiore.
- **Audio fisico**: sink GStreamer (`osxaudiosink` / `wasapi2sink`), con device e canali
  configurabili. Lo stesso mixer alimenta l'NDI.
- **Slide**: rendering PDF con `hayro`, tutto in Rust (niente librerie da distribuire; se la
  resa di un deck vero non bastasse, l'alternativa è `pdfium-render`). PPTX e Keynote (Fase 14) vengono
  convertiti in PDF (LibreOffice headless, Keynote via AppleScript su Mac, PowerPoint via COM
  su Windows) e serve una revisione obbligatoria prima di andare in onda.
- **Pagine web**: le **webview di sistema** già usate da Tauri (WKWebView su macOS, WebView2 su
  Windows), aperte tramite `wry` in una finestra dedicata, senza bordi, alla risoluzione
  d'uscita. I frame vengono catturati con le API di sistema (**ScreenCaptureKit** su macOS,
  **Windows.Graphics.Capture** su Windows, entrambe su GPU a 50/60 fps anche in 4K) e
  passati al motore. Anche l'audio della pagina entra nel mixer, catturato per processo:
  su Mac con un *process tap* di Core Audio sui processi di WebKit (che toglie l'audio dalle
  casse del Mac mentre lo catturiamo), su Windows con il loopback WASAPI per processo.
  La finestra resta sullo schermo, sotto le altre o dietro l'uscita fullscreen: fuori dallo
  schermo WebKit smette di disegnare. Binding macOS con `objc2` (niente ponti Swift).
  Non distribuiamo nessun motore web: niente peso aggiunto, aggiornamenti a carico del
  sistema. Il motore vede solo i trait `WebHost` e `LiveSource`, così in futuro si possono
  aggiungere Servo o CEF senza toccare il resto.
- **Server**: `axum` + `tokio`, messaggi JSON tipizzati e condivisi con il frontend
  (generazione dei tipi TS con `ts-rs` o `specta`).
- **UI**: Tauri 2 + Svelte. La stessa UI web è servita anche dal server per gli operatori remoti.
- **Grafiche**: renderer Rust (`vello` o `tiny-skia` + `cosmic-text` per il testo) su un layer
  con alpha. Escono come sorgente NDI separata (key+fill implicito), compositate nel programma
  o in entrambi i modi. *Da confermare alla Fase 11: in alternativa, template HTML renderizzati
  con la stessa pipeline webview + cattura della Fase 7.*

## Fasi

Ogni passo si chiude con qualcosa di **provabile** e con un commit suo. Si procede un passo
alla volta. Segni: ✅ fatto · 🌿 fatto su un ramo, da unire · ⬜ da fare · 🐞 difetto · 🔍 da controllare ·
🎯 traguardo della fase.

Com'è costruito il già fatto, e le misure: [docs/note-tecniche.md](docs/note-tecniche.md).

### Ordine proposto

1. Prove della sezione di pagina (7.5), sul ramo.
2. Difetti delle pagine web (F1), sul ramo: toccano gli stessi file.
3. Comandi alle sorgenti live (7.10a), poi YouTube e Vimeo, poi il resto della Fase 7:
   tutto sul ramo. Unione del ramo solo alla fine della fase (7.12), deciso il 16/12/2026.
4. **F4.2 (29,97 e 59,94) subito dopo l'unione**: cambia il formato di `project.json`, e
   tocca anche `live.rs`, che cambia sul ramo. Prima che ci siano progetti veri.
5. Controllo delle pagine dalla regia (7b).
6. Difetti di regia e slide (F2, F3) e il resto dell'uscita (F4).
7. App desktop alla pari con la CLI (A.0, A.1, A.2), poi la prova completa su Mac (A.3).
   🎯 *Traguardo:* una sessione vera su Mac, solo dall'app, con video, slide e pagine.
8. **Windows**: prima la base (W.1–W.3), poi le pagine web (W.4a–c). Serve un PC Windows vero.
9. Fasi 8–14. L'autenticazione (10.1) va prima del clicker (8.2): il leggio è un altro PC
   in rete.

### Controllo del 16/12/2026

Verificato sul codice di `main` (`9d8018e`) e sul ramo della sezione. Cosa vuol dire:
- **Provato davvero (in automatico, su questo Mac):** formattazione, clippy, build e
  controllo della UI, `cargo test` su main (88 test) e sul ramo (94), compreso il test NDI
  (il runtime c'è). CI di GitHub verde su macOS e Windows per `9d8018e`.
- **Non provato in questo controllo (niente prove a mano):** uscita fullscreen, NDI in OBS,
  scheda audio, app Tauri, pagine web vere. Per questi vale quello che dicono le note.
- **Cosa non coprono i test:** in CI il test NDI non fa niente (manca il runtime); le pagine
  web nei test sono finte (`FakeWeb`): cattura, audio e sezione vera sono provati solo a
  mano; la UI ha solo il controllo dei tipi, nessun test.
- Difetti e passi della roadmap confermati nel codice: F1.2, F1.5, F2.5, F2.6, F3.2, F4.2,
  A.1. Non programmati finora: F1.6 (già nelle note), F4.3, A.0, A.2, 7.10a (sotto).

### Fasi 0–6: base *(usabili su Mac, nessuna completa al 100%)*

| Fase | Cosa c'è | Manca per il 100% |
|---|---|---|
| 0 Fondamenta | workspace, CI macOS e Windows, prova di cattura web su Mac | prova di cattura su Windows (W.4a) e con YouTube (7.10b); 48 fps misurati, non 50 (F1.4); GStreamer dentro un installer mai provato (13.3a, 13.3b) |
| 1 Motore | video e immagini, load/play/pause/stop/seek, nero, hold, 1080p e 4K | 29,97 e 59,94 (F4.2); fullscreen su schermo esterno (F4); Windows (W.1) |
| 2 Uscite | NDI e scheda audio insieme, VU, provato con OBS (dalla CLI) | scheda multicanale vera (F4); nell'app Tauri la scheda audio non c'è (A.2); Windows (W.2) |
| 3 Progetto | modello dati, ingest, miniature, preflight | copia in parallelo |
| 4 Server | WebSocket e HTTP, stato unico, `--lan` | Windows (W.3) |
| 5 UI | rundown, preview/program, TAKE/NEXT/STOP, scorciatoie, trascina file, app Tauri | volume in onda (F2.5, F2.6), anteprima vera (F2.3), app senza pagine web e senza scheda audio (A.1, A.2), app su Windows e pacchetto (W.3, 13.3a, 13.3b) |
| 6 Slide PDF | deck in onda, avanti/indietro, griglia | «senza ritardi in 4K» non pieno: ~100 ms, fino a 460 nei salti (F4.1); deck veri (F3) |

### Fase 7 — Pagine web e YouTube *(in corso, solo Mac)*

🎯 *Fatta quando:* una sezione di una pagina e un video YouTube vanno in onda puliti, con audio
e senza alcun elemento del browser, a 1080p e in 4K.

**Sezione di pagina**
- ✅ **7.1** Pagina web come sorgente live: cue, take, stop, da CLI e dal progetto.
- ✅ **7.2** Audio della pagina nel mixer (process tap).
- ✅ **7.3** Sezione (blocco o rettangolo): motore, CLI, opzione del contributo, inspector.
- 🌿 **7.4** Scelta sulla pagina dalla UI, margine e colore di sfondo, pagina sempre larga 1920
  punti (ramo `claude/sezione-pagina-web-9cd68d`). Il 16/12 test e clippy passano sul ramo;
  unito a main darebbe conflitto solo in `ROADMAP.md` (si tiene quella di main: le note dei
  passi 3 e 4 sono già in `docs/note-tecniche.md`).
- ⬜ **7.5** Prove: siti veri (barre e banner fissi), UI da un altro computer, rettangolo
  scelto e mandato in onda, sezione a 4K.

**Pagina pulita e affidabile**
- ⬜ **7.6** Nascondere elementi con un clic, zoom, CSS personalizzato.
- ⬜ **7.7a** Blocco pubblicità. Prima una prova: su WebKit le regole vanno date come
  *content blocker* di WKWebView; il crate `adblock` forse serve solo a convertirle.
- ⬜ **7.7b** Banner cookie (regole note, poi clic finto: vedi 7b.1).
- ⬜ **7.8** Profilo per progetto: login fatto prima, cookie salvati nel progetto.
- ⬜ **7.9a** Istantanea: catturata in preparazione, va in onda senza rete.
- ⬜ **7.9b** Live con istantanea di riserva se cade la rete.
- ⬜ Scroll morbido, autoscroll e ricarica in onda: insieme al controllo remoto (7b.4).

**Video in rete**
- ⬜ **7.10a** Comandi alle sorgenti live nel motore: pausa, seek, volume, posizione e durata.
  Oggi una sorgente live non ha timeline (niente pausa né seek, timer vuoto). Serve anche a
  F1.2 e a 7b.4.
- ⬜ **7.10b** YouTube: pagina interna con il player embed senza controlli, comandata da
  TAKE/PAUSA/SEEK/volume, con posizione e durata nel timer.
- ⬜ **7.10c** Pausa e fine senza «video suggeriti»: si congela l'ultimo frame; azione di
  fine (hold o nero) come per le clip.
- ⬜ **7.11** Preflight del video (incorporabile, durata, miniatura, avviso pubblicità) e Vimeo.
- Da decidere: scaricare prima il video (solo con i diritti) e usarlo come clip normale.

**Chiusura**
- ⬜ **7.12** Unione del ramo in main, a fine fase. Fino ad allora il lavoro della Fase 7 (e
  di F1) continua sul ramo: su main si toccherebbero gli stessi file e i conflitti
  crescerebbero.

### Fase 7b — Controllo delle pagine web dalla regia

Oggi dalla regia si fa cue, take, stop e si sceglie la sezione; la pagina non si tocca.

- ⬜ **7b.1** Prova: bastano i clic finti via JavaScript (video con audio, riquadri di altri
  siti) o servono eventi veri di macOS sulla webview?
- ⬜ **7b.2** Clic e scorrimento su una pagina **pronta** (banner cookie, schede).
- ⬜ **7b.3** Tastiera e testo (login).
- ⬜ **7b.4** Controllo della pagina **in onda**: scorrere, autoscroll, ricarica, play/pausa.
- ⬜ **7b.5** Regole: chi controlla con più operatori, controllo durante un take, conferma
  in onda.
- 🎯 *Fatta quando:* da un altro computer si chiude un banner su una pagina pronta e si scorre
  una pagina in onda.

## Difetti

### F1 — Pagine web
- 🐞 **F1.1** Finestra web coperta o su un altro Space: la pagina non si disegna e il program
  esce scuro, senza avvisi. Serve almeno un allarme in regia; meglio se non può succedere.
- 🐞 **F1.2** Il volume del contributo non si applica alle pagine al cue (il server non lo
  passa alla sorgente live). Piccolo; il resto dei comandi live arriva con 7.10a.
- 🐞 **F1.3** Prima che il process tap parta, la pagina si può sentire per un attimo dalle casse.
- 🐞 **F1.4** ~48 frame/s su uscita a 50: ogni tanto un frame ripetuto (prima misurare).
- 🐞 **F1.5** L'indirizzo viaggia al posto del percorso negli eventi del canale: serve un tipo.
- 🐞 **F1.6** Una sola finestra web alla volta: con una pagina in onda non si mette in cue
  un'altra pagina (errore). Due pagine di fila in scaletta oggi non si fanno senza passare
  dal nero. Sul ramo vale anche per la scelta della sezione. Va risolto prima di YouTube
  (pagina → video YouTube è il caso normale).
- 🔍 Da tenere d'occhio: program scuro al cue (corretto, provato solo poche volte); pagina
  scesa da sola una volta (non riprodotto).

### F2 — Regia e UI
- 🐞 **F2.1** UI ferma su «Collego il server…» al primo caricamento (visto, causa non trovata).
- 🐞 **F2.2** «PRONTO» comparso solo dopo aver ricaricato la pagina (visto una volta).
- 🐞 **F2.3** Anteprima del contributo pronto: oggi c'è solo la miniatura.
- 🐞 **F2.4** Nell'app Tauri gli schermi su macOS sono solo numeri.
- 🐞 **F2.5** Dalla UI non si cambia il volume della clip **in onda**: il comando `volume` c'è
  nel server, ma nessun cursore lo usa (il volume del contributo vale dal prossimo cue).
- 🐞 **F2.6** Il volume generale (master) si regola solo da `playout run`: né server né UI.

### F3 — Slide
- 🐞 **F3.1** Memoria alta: fino a ~2 GB con slide pesanti, ~1,5 GB all'import.
- 🐞 **F3.2** Un deck pronto riparte sempre da pagina 1.
- 🐞 **F3.3** Griglia mai provata nell'app Tauri.
- 🔍 Provare deck veri esportati da PowerPoint, Canva e Google Slides.

### F4 — Uscita e tempi
- 🐞 **F4.1** Ritardo comando → uscita ancora ~70–90 ms (~120–140 con NDI).
- 🐞 **F4.2** Formati 29,97 e 59,94 richiesti ma non gestiti: il formato ha fps interi
  (`OutputFormat.fps`), anche in `project.json`. Cambiarlo tocca il file del progetto (campo
  `version`, lettura dei progetti vecchi): meglio prima che ci siano progetti veri.
- 🐞 **F4.3** Test con tempi instabili: `audio_segue_la_clip` è fallito una volta in CI su
  macOS (16/12), poi corretto aspettando gli eventi. Tenere d'occhio i test del canale;
  un test rosso a caso fa ignorare quelli veri.
- 🔍 Fullscreen su schermo HDMI esterno, scheda multicanale, allineamento scheda/NDI in sala,
  prova lunga (ore, non 10 secondi).

### W — Windows
Compila e passa i test in CI, ma non è mai stato provato su una macchina vera. Serve un PC
Windows (non una macchina virtuale: cattura e GPU).
- ⬜ **W.1** Motore e finestra d'uscita. **W.2** NDI e audio (`wasapi2sink`).
- ⬜ **W.3** Server, UI e app.
- Pagine web su Windows: è quasi una Fase 7 nuova, dopo A.0.
  - ⬜ **W.4a** Cattura della finestra WebView2 (Windows.Graphics.Capture; il codice in
    `capture/windows.rs` c'è, mai provato).
  - ⬜ **W.4b** Audio della pagina (loopback WASAPI per processo).
  - ⬜ **W.4c** Sezione, scelta sulla pagina e larghezza 1920 su WebView2.

### A — App desktop
L'app è quella che userà l'operatore, ma oggi ha meno della CLI.
- ⬜ **A.0** Host web condiviso: oggi finestra, cattura e zoom a 1920 punti stanno in
  `apps/playout-cli/src/web.rs`. Vanno in `playout-web`, così li usano CLI e app (e Windows).
- ⬜ **A.1** Pagine web nell'app Tauri (oggi «non supportato»).
- 🐞 **A.2** Nell'app non c'è l'uscita sulla scheda audio (solo finestra, NDI e anteprima),
  né scelta della scheda, dei canali, del ritardo e del volume generale.
- ⬜ **A.3** Provare l'app su Mac con video, slide e pagine web, dall'inizio alla fine.

## Fasi successive

### Fase 8 — Clicker e monitor di confidenza
- ⬜ **8.1** Pagina del monitor di confidenza: slide corrente e successiva, orologio.
- ⬜ **8.2** Clicker dal PC del leggio: la pagina cattura i tasti (PagSu/PagGiù, frecce, B) e li
  manda al server. Comanda solo il relatore in onda; la regia può bloccarlo. Il leggio è un
  altro PC in rete (`--lan`): senza 10.1 chiunque in rete comanda tutto.
- ⬜ **8.3** Timer dell'intervento con soglie colore, note, messaggi dalla regia.
- ⬜ **8.4** Se serve: clicker sulla macchina di playout (tasti globali, permesso
  Accessibilità).
- 🎯 *Fatta quando:* il relatore avanza con il clicker e vede la slide successiva e il tempo.

### Fase 9 — Integrazione OBS
- ⬜ **9.1** `playout-obs` con `obws`: connessione e stato.
- ⬜ **9.2** Cambio scena al TAKE e a fine contributo.
- ⬜ **9.3** Tally: bordo rosso nella UI quando la sorgente è in program.
- 🎯 *Fatta quando:* TAKE di un video → OBS passa alla scena; a fine video torna alla camera.

### Fase 10 — Multi-operatore e multi-sala
- ⬜ **10.1** Autenticazione (oggi con `--lan` chiunque in rete comanda).
- ⬜ **10.2** Ruoli: Regia, Contenuti, Slide/Relatore, Sola lettura.
- ⬜ **10.3** Lock sugli elementi in onda e registro delle azioni con autore.
- ⬜ **10.4** Upload da remoto con permessi (l'upload HTTP c'è già, aperto a tutti).
- ⬜ **10.5** Scoperta delle sale in LAN (mDNS).
- 🎯 *Fatta quando:* tre operatori su tre PC lavorano sulla stessa sala senza conflitti.

### Fase 11 — Grafiche
- ⬜ **11.1** Prova: renderer Rust o template HTML con la cattura della Fase 7?
- ⬜ **11.2** Lower third dai dati del relatore, con alpha (NDI dedicato e/o sul program).
- ⬜ **11.3** Animazioni, titolo panel, «prossimo intervento», logo.
- ⬜ **11.4** Editor semplice dei template.
- 🎯 *Fatta quando:* al TAKE di un relatore il lower third si popola e va in onda in OBS.

### Fase 12 — Uscite e controlli aggiuntivi
- ⬜ **12.1** Companion / Stream Deck (HTTP/OSC).
- ⬜ **12.2** Syphon (macOS) e Spout (Windows).
- ⬜ **12.3** DeckLink SDI/HDMI (fill + key).

### Fase 13 — Affidabilità e rilascio
- ⬜ **13.1** Stress test: 4K per ore, deck enormi, riconnessioni.
- ⬜ **13.2** Watchdog del motore e ripresa dello stato.
- ⬜ **13.3a** Pacchetto macOS firmato e notarizzato, con GStreamer dentro e verifica di NDI.
- ⬜ **13.3b** Installer Windows firmato, con GStreamer dentro e verifica di NDI.
- ⬜ **13.4** Manuale operatore.

### Fase 14 — PPTX e Keynote *(per ultima)*
- ⬜ **14.1** Conversione in PDF e schermata di revisione.
- ⬜ **14.2** Video dentro i deck come contributi collegati.
- 🎯 *Fatta quando:* un PPTX e un Keynote con video vanno in onda dopo la revisione.

## Rischi noti

- **Distribuzione di GStreamer** su Windows/macOS: va incluso nell'installer. Doveva essere
  provato presto (Fase 0), ma non è stato fatto: oggi serve GStreamer installato a parte.
  Conviene una prova di pacchetto (13.3a) già dopo A.3, non alla fine.
- **Rami lunghi**: il ramo della sezione resta aperto fino a fine Fase 7. Più dura, più
  conflitti con main; su main, nel frattempo, solo lavoro che non tocca pagine web e server.
- **Target condiviso fra worktree**: i test rigenerano i tipi TypeScript (ts-rs); con la
  stessa cartella `target` per main e per il ramo, una volta li hanno scritti nella copia
  sbagliata. Controllare `git status` su `web/src/lib/types` dopo i test.
- **4K via NDI**: banda di rete; valutare NDI HX o 10 GbE.
- **Conversione PPTX**: la fedeltà non è garantita (font, animazioni), quindi resta il
  passaggio di revisione obbligatorio.
- **Cattura delle webview**: due implementazioni (macOS e Windows). Su Mac servono i permessi
  *Registrazione schermo* e *Registrazione audio di sistema*, e il process tap richiede
  macOS 14.2+. I pid dei processi di WebKit si leggono da proprietà private di WKWebView
  (`_webProcessIdentifier`, `_gpuProcessIdentifier`): vanno ricontrollate a ogni major di
  macOS. La finestra catturata non deve mai essere minimizzata né spostata fuori schermo.
- **Motori diversi**: WebKit su Mac e Chromium/Edge su Windows possono mostrare la stessa
  pagina in modo leggermente diverso. L'anteprima nella UI usa lo stesso motore dell'uscita.
- **YouTube in embed**: dipende dalla rete della sala, i video monetizzati possono mostrare
  pubblicità e alcuni video non sono incorporabili. Il preflight lo segnala.
- **Hotkey globali su macOS**: richiedono il permesso di Accessibilità; per questo la via
  consigliata è il clicker sul monitor di confidenza.

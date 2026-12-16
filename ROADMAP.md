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

1. Chiudere la sezione di pagina (7.4, 7.5) e unire il ramo.
2. Difetti delle pagine web (F1).
3. YouTube e Vimeo (7.10, 7.11), poi il resto della Fase 7.
4. Controllo delle pagine dalla regia (7b).
5. Difetti di regia e slide (F2, F3) e uscita (F4).
6. **Windows (W)** prima di andare avanti: non è mai stato provato su hardware.
7. Fasi 8–14.

### Fasi 0–6: base *(usabili su Mac, nessuna completa al 100%)*

| Fase | Cosa c'è | Manca per il 100% |
|---|---|---|
| 0 Fondamenta | workspace, CI macOS e Windows, prova di cattura web su Mac | prova di cattura su Windows (W.4) e con YouTube (7.10); 48 fps misurati, non 50 (F1.4) |
| 1 Motore | video e immagini, load/play/pause/stop/seek, nero, hold, 1080p e 4K | 29,97 e 59,94 (F4.2); fullscreen su schermo esterno (F4); Windows (W.1) |
| 2 Uscite | NDI e scheda audio insieme, VU, provato con OBS | scheda multicanale vera (F4); Windows (W.2) |
| 3 Progetto | modello dati, ingest, miniature, preflight | copia in parallelo |
| 4 Server | WebSocket e HTTP, stato unico, `--lan` | Windows (W.3) |
| 5 UI | rundown, preview/program, TAKE/NEXT/STOP, scorciatoie, trascina file, app Tauri | volume in onda (F2.5, F2.6), anteprima vera (F2.3), app su Windows e pacchetto (W.3, 13.3) |
| 6 Slide PDF | deck in onda, avanti/indietro, griglia | «senza ritardi in 4K» non pieno: ~100 ms, fino a 460 nei salti (F4.1); deck veri (F3) |

### Fase 7 — Pagine web e YouTube *(in corso, solo Mac)*

🎯 *Fatta quando:* una sezione di una pagina e un video YouTube vanno in onda puliti, con audio
e senza alcun elemento del browser, a 1080p e in 4K.

**Sezione di pagina**
- ✅ **7.1** Pagina web come sorgente live: cue, take, stop, da CLI e dal progetto.
- ✅ **7.2** Audio della pagina nel mixer (process tap).
- ✅ **7.3** Sezione (blocco o rettangolo): motore, CLI, opzione del contributo, inspector.
- 🌿 **7.4** Scelta sulla pagina dalla UI, margine e colore di sfondo, pagina sempre larga 1920
  punti (ramo `claude/sezione-pagina-web-9cd68d`).
- ⬜ **7.5** Prove e unione: siti veri (barre e banner fissi), UI da un altro computer,
  rettangolo scelto e mandato in onda, sezione a 4K.

**Pagina pulita e affidabile**
- ⬜ **7.6** Nascondere elementi con un clic, zoom, CSS personalizzato.
- ⬜ **7.7** Banner cookie e blocco pubblicità (crate `adblock`).
- ⬜ **7.8** Profilo per progetto: login fatto prima, cookie salvati nel progetto.
- ⬜ **7.9** Live, istantanea, o live con istantanea di riserva se cade la rete.
- ⬜ Scroll morbido, autoscroll e ricarica in onda: insieme al controllo remoto (7b.4).

**Video in rete**
- ⬜ **7.10** YouTube: player embed senza controlli, comandato da TAKE/PAUSA/SEEK/volume;
  in pausa si congela l'ultimo frame (niente «video suggeriti»).
- ⬜ **7.11** Preflight del video (incorporabile, durata, miniatura, avviso pubblicità) e Vimeo.
- Da decidere: scaricare prima il video (solo con i diritti) e usarlo come clip normale.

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
- 🐞 **F1.2** Il volume del contributo non si applica alle pagine al cue.
- 🐞 **F1.3** Prima che il process tap parta, la pagina si può sentire per un attimo dalle casse.
- 🐞 **F1.4** ~48 frame/s su uscita a 50: ogni tanto un frame ripetuto (prima misurare).
- 🐞 **F1.5** L'indirizzo viaggia al posto del percorso negli eventi del canale: serve un tipo.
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
- 🐞 **F4.2** Formati 29,97 e 59,94 richiesti ma non gestiti.
- 🔍 Fullscreen su schermo HDMI esterno, scheda multicanale, allineamento scheda/NDI in sala,
  prova lunga (ore, non 10 secondi).

### W — Windows
Compila e passa i test in CI, ma non è mai stato provato su una macchina vera.
- ⬜ **W.1** Motore e finestra d'uscita. **W.2** NDI e audio (`wasapi2sink`).
- ⬜ **W.3** Server, UI e app. **W.4** Pagine web: cattura, audio, sezione (oggi «non
  supportato»).

### A — App desktop
- ⬜ **A.1** Pagine web nell'app Tauri (oggi «non supportato»).
- ⬜ **A.2** Provare l'app su Mac con slide e pagine web, dall'inizio alla fine.

## Fasi successive

### Fase 8 — Clicker e monitor di confidenza
- ⬜ **8.1** Pagina del monitor di confidenza: slide corrente e successiva, orologio.
- ⬜ **8.2** Clicker dal PC del leggio: la pagina cattura i tasti (PagSu/PagGiù, frecce, B) e li
  manda al server. Comanda solo il relatore in onda; la regia può bloccarlo.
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
- ⬜ **10.4** Upload da remoto e scoperta delle sale in LAN (mDNS).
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
- ⬜ **13.3** Installer firmati con verifica di GStreamer e NDI.
- ⬜ **13.4** Manuale operatore.

### Fase 14 — PPTX e Keynote *(per ultima)*
- ⬜ **14.1** Conversione in PDF e schermata di revisione.
- ⬜ **14.2** Video dentro i deck come contributi collegati.
- 🎯 *Fatta quando:* un PPTX e un Keynote con video vanno in onda dopo la revisione.

## Rischi noti

- **Distribuzione di GStreamer** su Windows/macOS: va incluso nell'installer e testato
  presto (Fase 0).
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

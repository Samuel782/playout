# Note tecniche e misure delle fasi fatte

Com'è costruito quello che c'è già, cosa bisogna sapere e le misure prese. Il piano sta in
[ROADMAP.md](../ROADMAP.md). Gli «Aperti» qui sotto sono quelli di quando la fase è stata
scritta: la lista aggiornata di difetti e prove è nella ROADMAP.

### Fase 0 — Fondamenta *(fatta: CI verde su macOS e Windows)*
- Workspace Cargo, lint (clippy, rustfmt), logging (`tracing`), configurazione.
- Installazione GStreamer (Mac: pkg ufficiale o brew; Windows: MSVC runtime + devel).
- CI GitHub Actions su macOS e Windows (build + test).
- Prova webview e cattura: una pagina (con audio, es. YouTube) aperta con `wry` e catturata
  a 50 fps su Mac e Windows, con la finestra nascosta alla vista dell'operatore.
- ✅ *Fatto quando:* `cargo build` passa su entrambe le piattaforme e un test GStreamer
  "videotestsrc" gira in CI.
- *Risultati della prova su Mac (6/12/2026):* cattura a 48 fps con schermo a 60 Hz, buco
  massimo ~25 ms, anche con la finestra coperta da un'altra. Audio WebAudio catturato con il
  process tap. Fuori schermo la pagina va in pausa (0 fps); con opacità quasi zero la
  trasparenza finisce nei frame. Aperti: livello audio misurato più basso del previsto
  (-47 contro -23 dBFS, da calibrare), audio su Windows, prova con YouTube.

### Fase 1 — Motore minimo *(fatta su Mac; Windows da provare su hardware vero)*
- `playout-engine`: un canale di program con video e immagini, su una finestra fullscreen
  sullo schermo scelto.
- Comandi: load / play / pause / stop / seek, hold dell'ultimo frame, nero.
- Formato di uscita fisso per sala (es. 1080p50, 2160p50) con scaling e letterbox automatici.
- `playout-cli` per pilotarlo da terminale.
- ✅ *Fatto quando:* un MP4/MOV (H.264, HEVC, ProRes) va in onda fullscreen fluido a 1080p e 4K.
- *Com'è fatto:* una pipeline di uscita sempre accesa (nero live + `compositor` + sink) e una
  pipeline per clip (`uridecodebin3` → scala con letterbox → `intersink`). L'uscita legge il
  program con `intersrc`, che cambia producer al take: così il cue prepara la clip
  successiva mentre l'altra è in onda e il taglio è netto. Il nero è l'alpha del pad del
  program; l'hold viene da sé, perché il compositor ripete l'ultimo frame.
- *Da sapere:*
  - `intersrc` lascia i timestamp del player: l'uscita li riporta al proprio tempo (stesso
    orologio di sistema per tutte le pipeline). Senza, il sink vero scarta tutto per QoS.
  - Un `intersink` appena creato cancella le iscrizioni al producer `default` (plugin 0.15):
    l'uscita parte con un nome suo.
- *Misure su Mac M2 (6/12/2026, `playout bench`):* tutte le clip di prova (H.264, HEVC,
  ProRes; 1080p50, 2160p50, 4:3 a 25p, PNG, JPG) vanno a ritmo pieno sia in uscita 1080p50
  sia 2160p50, senza frame scartati. Buco massimo di solito 24–30 ms, qualche picco a
  50–90 ms all'avvio in 4K. 4K nativo con decodifica hardware: ~0,2 core; upscale da 1080p a
  4K: ~1,2 core (scaling su CPU). In finestra (`glimagesink`) 4K a ~48 fps, 0 scartati.
- *Aperti:* prova fullscreen su schermo esterno/HDMI da parte dell'operatore; Windows
  (`d3d11videosink` su HWND) mai provato su hardware; l'audio delle clip è scartato fino
  alla Fase 2 (fatto); frame rate frazionari (29,97/59,94) non ancora gestiti nel formato.

### Fase 2 — Uscite NDI e audio *(fatta su Mac, provata con OBS; Windows da provare)*
- Trait `Output`; uscita NDI (video + audio); uscita audio su device con selezione dei canali.
- Metering audio (VU) esposto come eventi.
- ✅ *Fatto quando:* OBS riceve la sorgente NDI con audio e lo stesso audio esce dalla
  scheda fisica, in sync.
- *Com'è fatto:* l'audio delle clip va all'uscita con un secondo `intersink` (`<clip>-audio`)
  e entra in un `audiomixer` su silenzio live (48 kHz, F32, stereo), come il video nel
  compositor. Il take cambia insieme video e audio; nero e hold sono silenzio. Dopo
  compositor e mixer ci sono due `tee`: ogni uscita (`OutputTarget`) aggancia il suo bin
  (`VideoWindow`, `Ndi`, `AudioDevice`, probe per i test). NDI usa `ndisinkcombiner`, che
  mette in ogni frame l'audio dello stesso intervallo. La scheda audio smista sinistro e
  destro sui canali scelti con la matrice di `audioconvert`. `level` manda `Event::Levels`
  ogni 50 ms. Volume per clip e master.
- *Da sapere:*
  - Un solo orologio (quello di sistema) per uscita e player; la scheda audio gli va dietro.
  - Su macOS il plugin NDI non trova da solo il runtime in `/usr/local/lib`: il motore
    imposta `NDI_RUNTIME_DIR_V6`.
  - Il ramo audio del player nasce solo se la clip ha audio: un sink senza dati bloccherebbe
    il preroll.
  - L'audio si apre subito al take, il video al primo frame nuovo: così l'inizio dell'audio
    non si perde.
  - Dal comando all'uscita passano ~150 ms (latenza della pipeline di uscita).
- *Misure su Mac M2 (7/12/2026):* scarto A/V nei probe sotto un frame; via NDI (ricevitore
  nello stesso processo) ~3 ms. Costo NDI: ~0,5 core a 1080p50, ~0,7 core a 2160p50, 0 frame
  scartati.
- *Aperti:* prova con una scheda multicanale vera; allineamento scheda/NDI in
  sala (`offset_ms`); Windows (`wasapi2sink`, NDI) mai provato su hardware.

### Fase 3 — Progetto, ingest e preflight *(fatta su Mac)*
- Modello dati completo in `playout-core` e persistenza della cartella progetto.
- Ingest: copia dei media nel progetto, probe, miniature, controllo preflight (codec,
  risoluzione, VFR, audio assente/mono, durata) con stati ok / avviso / errore.
- ✅ *Fatto quando:* si crea un evento con sale, panel e relatori da CLI e i media vengono
  verificati.
- *Com'è fatto:* `playout-core` ha il modello (`Project` → `Room` → `Session` → `Panel` →
  `Speaker` → `Item`, più la libreria `Media`) e le regole di preflight, funzioni pure senza
  GStreamer. `project.json` ha un campo `version`; si salva su un file temporaneo e poi si
  rinomina. Id casuali di 6 caratteri. Il nuovo crate `playout-media` copia il file
  (`.part`, poi rinomina), legge le info con `Discoverer` e fa la miniatura con `playbin`
  al 10% della durata: decodifica un frame vero, quindi se fallisce il media è in errore.
  Un contributo punta a un media; lo stesso file (stessi byte) si copia una volta sola.
  `EndAction` ora sta nel core e il motore la usa da lì.
- *Da sapere:*
  - Il preflight confronta i media con il formato del progetto (`format`), non con la
    configurazione della macchina.
  - Il frame rate va bene se uno è multiplo dell'altro (25 su 50, 50 su 25); 29.97 su 50
    è un avviso. Le immagini non hanno regole di durata, frame rate o audio.
  - `project preflight` rilegge e ridecodifica solo i file cambiati o senza miniatura; per
    gli altri ripassa le regole (dopo un cambio di formato è istantaneo).
  - Le operazioni sul progetto (aggiunte, ricerche per id o nome, media non usati, conteggi)
    stanno in `playout-core`: la CLI e il server della Fase 4 usano le stesse.
  - Su macOS la copia usa `clonefile` (APFS): anche un 4K ProRes entra in meno di un secondo
    se sta sullo stesso disco.
- *Aperti:* niente comandi per togliere o spostare elementi (arrivano con la UI); copia in
  parallelo; `run` non legge il progetto (lo fa `serve`, Fase 4).

### Fase 4 — Server di controllo *(fatta su Mac)*
- `playout-server`: API WebSocket (comandi ed eventi) + HTTP (upload media, miniature).
- Stato autoritativo, snapshot alla connessione, eventi incrementali.
- ✅ *Fatto quando:* due client WS vedono lo stesso stato e la stessa riproduzione in tempo reale.
- *Com'è fatto:* `playout-server` è una libreria (axum + tokio) che riceve un `Channel` già
  aperto e il progetto; `playout serve` apre le uscite nel formato del progetto e fa girare
  il server su un altro thread (su macOS la finestra resta sul main thread). Lo stato è
  uno solo: progetto, revisione e riproduzione (contributo in onda e pronto, posizione,
  pausa, nero). Ogni modifica salva `project.json` e manda il progetto intero a tutti
  (pochi KB). La riproduzione si manda quando cambia, controllata 4 volte al secondo; i
  livelli audio al massimo 10 volte al secondo. Un client che resta indietro riceve un
  nuovo snapshot. Pagina di debug (ora su `/debug`) per provare dal browser.
- *Da sapere:*
  - I comandi girano su un thread a parte (il cue fa il preroll) e quelli del canale
    passano uno alla volta: un take dato durante un cue aspetta il cue e manda in onda
    quella clip.
  - L'upload scrive il file a pezzi in `media/.upload-*.part`, poi lo sposta in `media/`
    (stessi controlli di `add contributo`, compresi i doppioni). Lettura e miniatura
    avvengono fuori dal lock: intanto gli altri comandi vanno avanti. Un ingest alla volta.
  - Si ascolta su `127.0.0.1:<server_port>` (7480); `--lan` apre alla rete. Niente
    autenticazione fino alla Fase 10.
- *Aperti:* prova su Windows. (In/out e loop, tipi TypeScript, togliere e spostare,
  avanzamento dell'upload: fatti nella Fase 5.)

### Fase 5 — UI operatore
- App Tauri: rundown ad albero (sessione → panel → relatore → contributi), drag & drop dei
  file, preview/program, pulsanti TAKE/NEXT/STOP, timer del contributo (trascorso/rimanente).
- Scorciatoie da tastiera per la regia.
- ✅ *Fatto quando:* si gestisce un'intera sessione di prova solo dalla UI.

**Stato: fatta.**
- *Motore:* in/out e loop del contributo (seek di segmento, re-seek senza flush a fine
  giro); uscita `JpegPreview` per l'anteprima del program.
- *Server:* `next` e `auto_next`, modifiche (`rename`, `set_*`, `remove`, `move`, rifiutati
  sull'elemento in onda o pronto), `/program.mjpg`, comandi di un client in ordine. Tipi
  TypeScript generati con ts-rs (la CI controlla che siano aggiornati).
- *UI web* (Svelte 5, `web/`): servita dal server su `/`, la stessa nel browser e nell'app.
- *App Tauri* (`apps/playout-desktop`): pagina iniziale (progetto, schermo, NDI, rete),
  canale e server dentro l'app, finestra d'uscita nativa senza webview (se la UI si blocca
  l'uscita continua). Chiudere la finestra principale chiude tutto.
- *Aperti:* prova su Windows dell'app; pacchetto firmato; nomi degli schermi su macOS
  (Tauri dà un numero); anteprima del preview (ora è la miniatura).

### Fase 6 — Slide (PDF)
- PDF → render alla risoluzione di uscita (anche 4K), cache delle pagine, avanti/indietro
  istantaneo.
- Solo PDF: PPTX e Keynote arrivano per ultimi (Fase 14). Nel frattempo si esporta il deck
  in PDF a mano.
- ✅ *Fatto quando:* un deck di 80 slide scorre senza ritardi in 4K.

**Stato: fatti i due passi** (disegno, motore, CLI; poi server e UI). Il ritardo al cambio di
slide è ridotto, non sparito (vedi sotto).
- *Server e UI:* comandi `turn` e `page` sul deck in onda, con una coda loro (un cue lento
  non li ferma); `playback.slide` dice pagina e totale a tutti i client. All'import ogni
  pagina ha la sua miniatura (`thumbs/<id>/<n>.jpg`). La griglia sta sotto i monitor e
  segue quello che è in onda; ←/→ e PagSu/PagGiù sfogliano.
- *Limiti:* un deck pronto parte sempre dalla pagina 1; l'app Tauri non è stata provata
  con la griglia.
- *Com'è fatto:* `playout-media` apre il PDF e disegna una pagina alla volta in RGBA; il
  motore riceve solo frame (trait `Slides` in `playout-core`). Il player di un deck è
  `appsrc → imagefreeze → intersink`: cue, take, nero e hold sono quelli delle immagini. Un
  thread del deck disegna l'ultima pagina chiesta e prepara le vicine (2 indietro, 3
  avanti). All'import si disegnano in piccolo tutte le pagine, per gli avvisi del
  preflight (font non incorporati, immagini illeggibili).
- *Da sapere:* le slide non hanno pausa, seek, in/out, loop né volume. Una pagina che non si
  disegna lascia in onda quella di prima. In nero si può cambiare pagina.
- *Misure su Mac M2 (13/12/2026, `playout bench deck.pdf`, uscita 2160p50, 0 frame
  scartati):* avanti, indietro e pressioni ogni 100 ms in ~100–115 ms (massimo 170), cioè la
  latenza dell'uscita. Salto a una pagina lontana: 150 ms (massimo 170) con 80 foto 4K, 230
  ms (massimo 460) con 80 slide Keynote con riflessi e ombre. Memoria del processo: ~0,5 GB
  con le foto; con le slide Keynote ~1,5 GB (massimo 2,1), per il disegno di pagine pesanti.
  Il disegno da solo, su 80 foto diverse, resta fermo a ~200 MB: non c'è una cache che
  cresce con il deck.
- *Da sapere (memoria):* il deck in onda e quello pronto hanno ognuno il suo thread e le sue
  pagine. Anche l'import pesa: ~1,5 GB con 80 pagine di prova (0,4 GB con 12),
  probabilmente per la cache di disegno condivisa fra le pagine. Da guardare.
- *Aperti:* prova con deck esportati da PowerPoint, Canva e Google Slides; Windows; la
  memoria si può ridurre.
- *Ritardo fra comando e uscita (ridotto il 14/12/2026):* cambio di slide in uscita, prima →
  dopo, sul Mac M2: 1080p50 ~100 → ~72 ms, 2160p50 ~123 → ~89 ms, 1080p25 ~180 → ~130 ms,
  1080p50 con NDI ~157 → ~127 ms. Per take, nero e audio il guadagno è solo quello della
  pipeline di uscita (80 → 70 ms senza NDI, 140 → 120 ms con NDI). Cosa è cambiato: sorgente nera non live, `processing-deadline` dei sink a 10 ms, blocchi
  audio di mezzo frame, attesa del combiner NDI dimezzata, `imagefreeze` dei deck live.
  I margini di compositor e audio del program restano quelli di prima.
- *Da sapere (ritardo):* si può scendere ancora (provato ~35 ms senza NDI) togliendo il
  margine al compositor e al mixer audio, ma con la CPU carica in 4K l'audio scatta. Con NDI
  il grosso resta in `ndisinkcombiner`, che tiene un frame per unirlo al suo audio. Le prove
  di tenuta sono di 10 s per volta (8 di fila pulite in 4K sotto carico): non per ore, né
  su Windows. Finestra in 4K (frame persi non peggio di prima) e audio ricevuto via NDI
  (buchi non peggio di prima) controllati sul Mac.

### Fase 7 — Pagine web e YouTube
- `playout-web`: webview di sistema in una finestra dedicata alla risoluzione d'uscita
  (1080p/4K), catturata e passata al motore, con l'audio della pagina nel mixer (quindi su
  NDI e su scheda fisica). Nessuna barra, cursore o scrollbar.
- **Selettore di sezione** nella UI (ruolo Contenuti):
  - *Modalità elemento*: passando il mouse sulla pagina si evidenziano i blocchi (come
    l'ispettore del browser) e un clic sceglie quello da mostrare. In onda va solo
    quell'elemento, scalato a tutto schermo, con sfondo e margini a scelta. Salviamo un
    selettore CSS, così la scelta regge anche se la pagina si sposta un po'.
  - *Modalità rettangolo*: si disegna un riquadro su una larghezza di pagina fissata, che
    viene ritagliato e scalato.
  - Più sezioni della stessa pagina diventano più contributi (es. tabella e grafico).
- **Pulizia della pagina**: blocco della pubblicità (crate `adblock`), chiusura dei banner
  cookie, elementi da nascondere con un clic, zoom, CSS personalizzato.
- **Live o istantanea**, per ogni pagina: *Live*, *Istantanea* (catturata in preparazione,
  funziona senza rete) oppure *Live con fallback* sull'istantanea se la rete cade.
- **Profilo persistente per progetto**: l'operatore fa il login prima (es. dashboard
  privati) e i cookie restano salvati nel progetto.
- In onda: scroll morbido da operatore o clicker, autoscroll a velocità impostata, refresh.
- **YouTube / Vimeo**:
  - Player embed ufficiale dentro una pagina interna, senza controlli né overlay, comandato
    dai nostri TAKE/PAUSA/SEEK/volume.
  - In pausa congeliamo noi l'ultimo frame, così non compaiono i "video suggeriti".
  - Preflight: verifica che il video sia incorporabile, durata, miniatura, avviso se il video
    può mostrare pubblicità (in embed non si possono togliere).
  - *Da decidere:* import offline (scaricare prima il video, solo per contenuti di cui si
    hanno i diritti), così diventa un normale contributo video senza bisogno di rete.
- ✅ *Fatto quando:* una sezione di una pagina e un video YouTube vanno in onda puliti, con
  audio e senza alcun elemento del browser, sia a 1080p sia in 4K.
- *Passo 1 (primo giro, solo Mac, video e audio):* una pagina web si porta in onda dalla CLI con
  `load https://…`, e dal progetto: `MediaKind::Web` (nessun file, `source` = indirizzo),
  comando `add_web`, campo «Aggiungi pagina» nella libreria della UI; `playout serve` dà al
  server l'host web della CLI (`Server::set_web_host`). Il motore riceve frame da una `LiveSource` (`playout-engine`), la CLI
  apre la finestra nello stesso loop dell'uscita e la cattura con ScreenCaptureKit
  (`apps/playout-cli/src/web.rs`). Provato con una pagina vera: cue, take, stop e chiusura
  della finestra. Limiti noti:
  - una sola finestra web alla volta: mettere in cue una seconda pagina mentre un'altra è
    pronta o in onda dà un errore, finché la prima non esce;
  - audio (Mac): il process tap di Core Audio ascolta i processi di WebKit e li toglie dalle
    casse (`MutedWhenTapped`); il tono di prova a -20 dBFS di picco arriva nel program a
    -23 dBFS RMS, quindi la calibrazione era a posto (il -47 della Fase 0 era una misura
    sbagliata). Il tap parte appena un processo della pagina ha un oggetto audio e si
    riprova ogni mezzo secondo. Il volume del contributo non si applica alle pagine al cue
    (si regola in onda con `vol`); prima che il tap parta la pagina può farsi sentire per un
    attimo dalle casse; su Windows l'audio non c'è;
  - ScreenCaptureKit manda ~48 fps su uno schermo a 60 Hz, l'uscita è a 50: ogni tanto un
    frame è ripetuto (piccolo scatto, da misurare);
  - a 4K (2160p50) la finestra web è più grande dello schermo del portatile, ma la cattura
    ha tutti e quattro gli angoli (provato con una pagina con quattro riquadri);
  - sezione di pagina (passo 1): `load <url> sel=<css>` o `load <url> rect=x,y,l,a` mostra
    solo un blocco o un rettangolo, scalato a tutto schermo con `transform` + `clip-path`
    (testo nitido, la pagina resta viva); un blocco che cambia misura viene reinquadrato; se
    il selettore non trova niente va in onda la pagina intera. Provato nel browser dell'app
    (anche blocco che cresce) e nella finestra vera (elemento, rettangolo, selettore
    assente). Una finestra web coperta da un'altra app non viene disegnata da WebKit: la
    cattura esce nera. Non usare `with_background_color` sulla webview: la rende trasparente e
    la cattura esce nera. Da provare ancora: siti con elementi fissi (barre, banner);
  - sezione di pagina (passo 2): la sezione è un'opzione del contributo (`Item.section`,
    `SetItem.section`, validata dal server) e arriva all'host al cue; nell'inspector, per le
    pagine web, «Parte della pagina» (intera / blocco con selettore / rettangolo). Provato
    dalla UI: salvata nel progetto, cue e take mostrano il blocco nel monitor del program.
    Corretto un difetto emerso qui: con `playout serve` (che ha anche l'anteprima, quindi più
    carico) la pagina a volte non veniva mai disegnata e il program restava scuro. WebKit
    decideva che la finestra, sempre sotto le altre, era coperta: l'occlusione si disattivava
    dopo l'inizio del caricamento. Ora si disattiva prima, e poi si carica la pagina (6 prove
    su 6 buone; prima 3 su 3 fallivano al primo cue);
  - la barra di scorrimento della pagina è nascosta (script di inizializzazione); la pagina
    resta scorrevole. Una volta la pagina era scesa da sola: non si è più ripetuto, e una
    pagina alta con un registro di scroll, rotella e tasti non ha visto nessun evento;
  - l'indirizzo viaggia al posto del percorso negli eventi del canale (`Event::Cued`,
    `Taken`…): scorciatoia da togliere con un tipo di percorso vero;
  - Tauri e Windows rispondono «non ancora supportato».

#### Sezione di pagina, passi 3 e 4 (ramo `claude/sezione-pagina-web-9cd68d`, non ancora unito)

  - sezione di pagina (passo 3): «Scegli sulla pagina» nell'inspector apre la pagina intera,
    muta e fuori onda, nella finestra web; la UI ne vede l'immagine (`/pick.mjpg`, 960 px, 8
    fps) e il mouse evidenzia i blocchi: clic per scegliere, ↑ ↓ per allargare e stringere,
    oppure si disegna un rettangolo; la rotella scorre per arrivare in fondo. Il selettore
    usa nell'ordine id, attributi e classi scritti a mano, poi la posizione (in quel caso la
    UI avvisa «fragile»). Una scelta alla volta; un cue di una pagina web la chiude (vince la
    messa in onda); con una pagina pronta o in onda non si apre. Comandi `pick_open`, `pick`,
    `pick_close`; con la scelta aperta le scorciatoie di regia non valgono;
  - le pagine si impaginano sempre larghe **1920 punti** (zoom della webview), su ogni
    schermo e anche in 4K: prima su uno schermo Retina erano 960 e sezioni e rettangoli
    cambiavano con lo schermo. Misurato nella finestra vera a 1080p e 4K;
  - limiti della scelta: non si clicca dentro la pagina (banner cookie e login restano);
    di un iframe si sceglie solo l'iframe intero; lo scorrimento è della pagina, non dei
    riquadri interni. La pagina in scelta è muta (ascoltato con una pagina che suona
    con `<audio>` e WebAudio). Non provato: siti veri, una UI da un altro computer;
  - sezione di pagina (passo 4): margine intorno alla sezione (0–400 punti) e colore di
    quello che sta fuori (margine e bande; nero se non detto), in `Section` e nell'inspector;
    dalla CLI non si impostano. Corretto un difetto del passo 1: un blocco senza sfondo suo
    usciva su nero (testo nero invisibile); ora dentro la sezione resta lo sfondo della
    pagina;

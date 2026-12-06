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
cargo run --release -p playout-cli -- bench --format 2160p50 testmedia/*
cargo run -p playout-web --example webcap  # prova webview + cattura (Fase 0)
scripts/make-test-media.sh                 # clip di prova in testmedia/ (solo macOS)
```

`run` apre l'uscita fullscreen sullo schermo scelto (`--windowed` per una finestra) e legge
i comandi dal terminale: `load <file> [black]`, `play`, `pause`, `seek 1:30`, `black`,
`stop`, `status`, `stats`, `quit`. `load` prepara la clip, `play` la manda in onda con un
taglio; alla fine resta l'ultimo frame, oppure nero con `load <file> black`.

`bench` manda in onda i file senza finestra e misura i frame al secondo della clip e il
buco più lungo fra due frame.

`webcap` accetta `--url`, `--placement visible|offscreen|behind|covered|transparent`,
`--seconds`, `--snapshot frame.ppm`. Su macOS chiede i permessi *Registrazione schermo* e
*Registrazione audio di sistema* all'app da cui lo lanci (Terminale, IDE…).

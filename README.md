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
cargo test --workspace                     # test, incluso videotestsrc
cargo run -p playout-cli -- doctor         # controlla GStreamer e plugin
cargo run -p playout-web --example webcap  # prova webview + cattura (Fase 0)
```

`webcap` accetta `--url`, `--placement visible|offscreen|behind|covered|transparent`,
`--seconds`, `--snapshot frame.ppm`. Su macOS chiede i permessi *Registrazione schermo* e
*Registrazione audio di sistema* all'app da cui lo lanci (Terminale, IDE…).

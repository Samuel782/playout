// Connessione al server di playout: lo stato arriva dal WebSocket, i comandi partono da qui.
// Tutte le UI collegate vedono lo stesso stato: qui non si cambia niente in locale.

import type { Command } from "./types/Command";
import type { Msg } from "./types/Msg";
import type { Playback } from "./types/Playback";
import type { Project } from "./types/Project";

export type Notice = { id: number; text: string; error: boolean };

const IDLE: Playback = {
  on_air: null,
  cued: null,
  position_ms: null,
  duration_ms: null,
  paused: false,
  black: true,
  auto_next: false,
};

class Server {
  project = $state<Project | null>(null);
  playback = $state<Playback>(IDLE);
  connected = $state(false);
  levels = $state<{ rms: number[]; peak: number[] }>({ rms: [], peak: [] });
  notices = $state<Notice[]>([]);
  /** Ora (performance.now) dell'ultimo `playback`: serve per far scorrere il timer. */
  playbackAt = $state(0);

  #ws: WebSocket | null = null;
  #nextId = 1;
  #pending = new Map<number, { resolve: (v: string | undefined) => void; reject: (e: Error) => void }>();

  connect() {
    const proto = location.protocol === "https:" ? "wss" : "ws";
    const ws = new WebSocket(`${proto}://${location.host}/ws`);
    this.#ws = ws;
    ws.onopen = () => (this.connected = true);
    ws.onclose = () => {
      this.connected = false;
      for (const p of this.#pending.values()) p.reject(new Error("connessione persa"));
      this.#pending.clear();
      setTimeout(() => this.connect(), 1000);
    };
    ws.onmessage = (e) => this.#handle(JSON.parse(e.data) as Msg);
  }

  #handle(m: Msg) {
    switch (m.type) {
      case "snapshot":
        this.project = m.project;
        this.#setPlayback(m.playback);
        break;
      case "project":
        this.project = m.project;
        break;
      case "playback": {
        const { type: _, ...pb } = m;
        this.#setPlayback(pb);
        break;
      }
      case "ended":
        break;
      case "clip_error":
        this.notify(`Errore${m.item ? " su " + itemLabel(this.project, m.item) : ""}: ${m.message}`, true);
        break;
      case "levels":
        this.levels = { rms: m.rms, peak: m.peak };
        break;
      case "reply": {
        const p = this.#pending.get(m.id);
        this.#pending.delete(m.id);
        if (m.ok) p?.resolve(m.created);
        else {
          this.notify(m.error ?? "errore", true);
          p?.reject(new Error(m.error ?? "errore"));
        }
        break;
      }
    }
  }

  #setPlayback(pb: Playback) {
    this.playback = pb;
    this.playbackAt = performance.now();
  }

  /** Manda un comando. Restituisce l'id dell'elemento creato, se ce n'è uno. Gli errori
   * appaiono già come avviso: chi chiama può ignorarli. */
  send(cmd: Command): Promise<string | undefined> {
    const ws = this.#ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) {
      this.notify("Server non collegato", true);
      return Promise.reject(new Error("non collegato"));
    }
    const id = this.#nextId++;
    ws.send(JSON.stringify({ id, ...cmd }));
    return new Promise((resolve, reject) => this.#pending.set(id, { resolve, reject }));
  }

  /** Come `send`, ma un errore non va oltre l'avviso. */
  run(cmd: Command) {
    this.send(cmd).catch(() => {});
  }

  notify(text: string, error = false) {
    const id = this.#nextId++;
    this.notices.push({ id, text, error });
    setTimeout(() => (this.notices = this.notices.filter((n) => n.id !== id)), error ? 6000 : 3000);
  }

  /** Posizione stimata adesso: fra due `playback` il timer va avanti da solo. */
  position(now: number): number | null {
    const pb = this.playback;
    if (pb.position_ms == null) return null;
    const running = pb.on_air != null && !pb.paused && !pb.black;
    const pos = pb.position_ms + (running ? now - this.playbackAt : 0);
    return pb.duration_ms != null ? Math.min(pos, pb.duration_ms) : pos;
  }
}

function itemLabel(project: Project | null, id: string): string {
  const item = project?.rooms
    .flatMap((r) => r.sessions)
    .flatMap((s) => s.panels)
    .flatMap((p) => p.speakers)
    .flatMap((s) => s.items)
    .find((i) => i.id === id);
  return project?.media.find((m) => m.id === item?.media)?.file ?? id;
}

export const server = new Server();

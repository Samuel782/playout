// Il rundown come lista piatta di righe (per tastiera, selezione e drag & drop) e qualche
// utilità sui tempi.

import type { Item } from "./types/Item";
import type { Level } from "./types/Level";
import type { Media } from "./types/Media";
import type { Project } from "./types/Project";

export type Kind = "room" | "session" | "panel" | "speaker" | "item";

/** Una riga del rundown. `parent` è l'id del genitore, `index` la posizione fra i fratelli. */
export type Row = {
  kind: Kind;
  id: string;
  parent: string;
  index: number;
  depth: number;
  name: string;
};

export const CHILD: Record<Kind, Kind | null> = {
  room: "session",
  session: "panel",
  panel: "speaker",
  speaker: "item",
  item: null,
};

export const PARENT: Record<Kind, Kind | null> = {
  room: null,
  session: "room",
  panel: "session",
  speaker: "panel",
  item: "speaker",
};

export const KIND_NAME: Record<Kind, string> = {
  room: "sala",
  session: "sessione",
  panel: "panel",
  speaker: "relatore",
  item: "contributo",
};

export function rows(p: Project): Row[] {
  const out: Row[] = [];
  p.rooms.forEach((room, ri) => {
    out.push({ kind: "room", id: room.id, parent: "", index: ri, depth: 0, name: room.name });
    room.sessions.forEach((s, si) => {
      out.push({ kind: "session", id: s.id, parent: room.id, index: si, depth: 1, name: s.name });
      s.panels.forEach((panel, pi) => {
        out.push({ kind: "panel", id: panel.id, parent: s.id, index: pi, depth: 2, name: panel.name });
        panel.speakers.forEach((sp, spi) => {
          out.push({ kind: "speaker", id: sp.id, parent: panel.id, index: spi, depth: 3, name: sp.name });
          sp.items.forEach((it, ii) => {
            const name = media(p, it.media)?.file ?? it.media;
            out.push({ kind: "item", id: it.id, parent: sp.id, index: ii, depth: 4, name });
          });
        });
      });
    });
  });
  return out;
}

export function items(p: Project): Item[] {
  return p.rooms
    .flatMap((r) => r.sessions)
    .flatMap((s) => s.panels)
    .flatMap((x) => x.speakers)
    .flatMap((s) => s.items);
}

export function item(p: Project, id: string | null | undefined): Item | undefined {
  return id ? items(p).find((i) => i.id === id) : undefined;
}

export function media(p: Project, id: string | undefined): Media | undefined {
  return id ? p.media.find((m) => m.id === id) : undefined;
}

export function status(m: Media | undefined): Level {
  const levels = (m?.preflight ?? []).map((i) => i.level);
  return levels.includes("error") ? "error" : levels.includes("warning") ? "warning" : "ok";
}

export const SYMBOL: Record<Level, string> = { ok: "✓", warning: "⚠", error: "✗" };

/** Durata di quello che va in onda: fra inizio e fine del contributo. */
export function itemDuration(it: Item, m: Media | undefined): number | null {
  const full = m?.info?.duration_ms;
  if (full == null) return null;
  return (it.out_ms ?? full) - (it.in_ms ?? 0);
}

/** `m:ss`, o `h:mm:ss`; con `tenths` anche i decimi. */
export function fmt(ms: number | null | undefined, tenths = false): string {
  if (ms == null || !isFinite(ms)) return "–:––";
  const neg = ms < 0;
  let t = Math.abs(ms);
  const h = Math.floor(t / 3_600_000);
  t -= h * 3_600_000;
  const m = Math.floor(t / 60_000);
  t -= m * 60_000;
  const s = Math.floor(t / 1000);
  const d = Math.floor((t % 1000) / 100);
  const mm = h ? String(m).padStart(2, "0") : String(m);
  const base = `${h ? h + ":" : ""}${mm}:${String(s).padStart(2, "0")}${tenths ? "." + d : ""}`;
  return neg ? "-" + base : base;
}

/** `1:23.4`, `83.4`, `83` → millisecondi; vuoto → null. */
export function parseTime(text: string): number | null | undefined {
  const t = text.trim();
  if (!t) return null;
  const parts = t.split(":").map(Number);
  if (parts.some((n) => !isFinite(n) || n < 0) || parts.length > 3) return undefined;
  const secs = parts.reduce((acc, n) => acc * 60 + n, 0);
  return Math.round(secs * 1000);
}

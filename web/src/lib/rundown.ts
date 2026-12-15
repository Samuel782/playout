// Il rundown come lista piatta di righe (per tastiera, selezione e drag & drop) e qualche
// utilità sui tempi.

import type { Item } from "./types/Item";
import type { Level } from "./types/Level";
import type { Media } from "./types/Media";
import type { Panel } from "./types/Panel";
import type { Project } from "./types/Project";
import type { Room } from "./types/Room";
import type { Session } from "./types/Session";
import type { Speaker } from "./types/Speaker";

export type Kind = "room" | "session" | "panel" | "speaker" | "item";

/**
 * Una riga del rundown, con il suo elemento. `parent` è l'id del genitore, `index` la
 * posizione fra i fratelli.
 */
export type Row = { id: string; parent: string; index: number; depth: number; name: string } & (
  | { kind: "room"; node: Room }
  | { kind: "session"; node: Session }
  | { kind: "panel"; node: Panel }
  | { kind: "speaker"; node: Speaker }
  | { kind: "item"; node: Item; media: Media | undefined }
);

export const CHILD: Record<Kind, Kind | null> = {
  room: "session",
  session: "panel",
  panel: "speaker",
  speaker: "item",
  item: null,
};

export const KIND_NAME: Record<Kind, string> = {
  room: "sala",
  session: "sessione",
  panel: "panel",
  speaker: "relatore",
  item: "contributo",
};

/** Il rundown in ordine e per id: si calcola una volta per versione del progetto. */
export type Rundown = { list: Row[]; byId: Map<string, Row> };

export function rundown(p: Project | null): Rundown {
  if (!p) return { list: [], byId: new Map() };
  const media = new Map(p.media.map((m) => [m.id, m]));
  const list: Row[] = [];
  p.rooms.forEach((room, ri) => {
    list.push({ kind: "room", node: room, id: room.id, parent: "", index: ri, depth: 0, name: room.name });
    room.sessions.forEach((s, si) => {
      list.push({ kind: "session", node: s, id: s.id, parent: room.id, index: si, depth: 1, name: s.name });
      s.panels.forEach((panel, pi) => {
        list.push({ kind: "panel", node: panel, id: panel.id, parent: s.id, index: pi, depth: 2, name: panel.name });
        panel.speakers.forEach((sp, spi) => {
          list.push({ kind: "speaker", node: sp, id: sp.id, parent: panel.id, index: spi, depth: 3, name: sp.name });
          sp.items.forEach((it, ii) => {
            const m = media.get(it.media);
            const name = m ? mediaName(m) : it.media;
            list.push({ kind: "item", node: it, media: m, id: it.id, parent: sp.id, index: ii, depth: 4, name });
          });
        });
      });
    });
  });
  return { list, byId: new Map(list.map((r) => [r.id, r])) };
}

/** La riga di un contributo, se `id` è un contributo. */
export function itemRow(r: Rundown, id: string | null | undefined) {
  const row = id ? r.byId.get(id) : undefined;
  return row?.kind === "item" ? row : undefined;
}

export function status(m: Media | undefined): Level {
  const levels = (m?.preflight ?? []).map((i) => i.level);
  return levels.includes("error") ? "error" : levels.includes("warning") ? "warning" : "ok";
}

/** I problemi del preflight, uno per riga (per il tooltip). */
export function issues(m: Media | undefined): string {
  return (m?.preflight ?? []).map((i) => i.message).join("\n") || "ok";
}

export const SYMBOL: Record<Level, string> = { ok: "✓", warning: "⚠", error: "✗" };

/** Durata di quello che va in onda: fra inizio e fine del contributo. */
export function itemDuration(it: Item, m: Media | undefined): number | null {
  const full = m?.info?.duration_ms;
  if (full == null) return null;
  return (it.out_ms ?? full) - (it.in_ms ?? 0);
}

/** Il nome da mostrare: il file, o l'indirizzo se è una pagina web (che non ha file). */
export function mediaName(m: Media): string {
  return m.file || m.source;
}

/** Il contributo ha una timeline (durata, in/out, fine, volume)? Le slide e le pagine web no. */
export function hasTimeline(m: Media | undefined): boolean {
  return m?.info?.kind !== "pdf" && m?.info?.kind !== "web";
}

/** La colonna durata: per immagini e slide non c'è un tempo. */
export function lengthLabel(m: Media | undefined, ms: number | null | undefined): string {
  if (m?.info?.kind === "image") return "img";
  if (m?.info?.kind === "pdf") return `${m.info.pages} pag`;
  if (m?.info?.kind === "web") return "web";
  return fmt(ms);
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

// Stato locale della UI (non condiviso con gli altri operatori): selezione, rinomina,
// trascinamento.

import type { Kind } from "./rundown";

export type Drag =
  | { type: "node"; kind: Kind; id: string; parent: string; index: number }
  | { type: "media"; id: string };

class Ui {
  /** Riga selezionata nel rundown. */
  selected = $state<string | null>(null);
  /** Riga in rinomina. */
  editing = $state<string | null>(null);
  drag = $state<Drag | null>(null);
  /** Riga sotto il trascinamento e dove cade: prima della riga o dentro. */
  drop = $state<{ id: string; mode: "before" | "into" } | null>(null);

  endDrag() {
    this.drag = null;
    this.drop = null;
  }
}

export const ui = new Ui();

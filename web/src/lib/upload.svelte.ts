// Upload dei file nella libreria del progetto, con avanzamento.

import { server } from "./server.svelte";

export type Upload = { id: number; name: string; sent: number; total: number; phase: "invio" | "analisi" };

let nextId = 1;

class Uploads {
  list = $state<Upload[]>([]);

  /** Carica un file; restituisce l'id del media (anche se c'era già). */
  send(file: File): Promise<string> {
    const up: Upload = { id: nextId++, name: file.name, sent: 0, total: file.size, phase: "invio" };
    this.list.push(up);
    const entry = () => this.list.find((u) => u.id === up.id);
    return new Promise<string>((resolve, reject) => {
      const xhr = new XMLHttpRequest();
      xhr.open("POST", `/media?name=${encodeURIComponent(file.name)}`);
      xhr.upload.onprogress = (e) => {
        const u = entry();
        if (u) u.sent = e.loaded;
      };
      xhr.upload.onload = () => {
        const u = entry();
        if (u) u.phase = "analisi";
      };
      xhr.onload = () => {
        if (xhr.status === 200) resolve(JSON.parse(xhr.responseText).media);
        else reject(new Error(xhr.responseText || `errore ${xhr.status}`));
      };
      xhr.onerror = () => reject(new Error("upload interrotto"));
      xhr.send(file);
    })
      .catch((e: Error) => {
        server.notify(`${file.name}: ${e.message}`, true);
        throw e;
      })
      .finally(() => (this.list = this.list.filter((u) => u.id !== up.id)));
  }

  /** Carica i file uno alla volta e li aggiunge al relatore, nell'ordine. */
  async addTo(speaker: string, files: File[]) {
    for (const f of files) {
      try {
        const media = await this.send(f);
        await server.send({ cmd: "add_item", speaker, media });
      } catch {
        // già segnalato
      }
    }
  }

  async library(files: File[]) {
    for (const f of files) await this.send(f).catch(() => {});
  }
}

export const uploads = new Uploads();

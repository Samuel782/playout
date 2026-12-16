<script lang="ts">
  // Dettagli della riga selezionata: nome e dati di panel e relatore, opzioni del
  // contributo (inizio/fine, loop, volume, fine), info e preflight del media.
  import { server } from "./server.svelte";
  import { ui } from "./ui.svelte";
  import { KIND_NAME, SYMBOL, fmt, hasTimeline, itemDuration, mediaName, parseTime, status } from "./rundown";
  import type { Item } from "./types/Item";
  import type { Panel } from "./types/Panel";
  import type { Section } from "./types/Section";
  import type { Speaker } from "./types/Speaker";

  const row = $derived(ui.selected ? server.rundown.byId.get(ui.selected) : undefined);
  const panel = $derived(row?.kind === "panel" ? row.node : undefined);
  const speaker = $derived(row?.kind === "speaker" ? row.node : undefined);
  const it = $derived(row?.kind === "item" ? row.node : undefined);
  const m = $derived(row?.kind === "item" ? row.media : undefined);
  const timeline = $derived(hasTimeline(m));
  const deck = $derived(m?.info?.kind === "pdf");

  const text = (v: string) => (v.trim() ? v.trim() : null);

  function setPanel(p: Panel, change: Partial<Pick<Panel, "start" | "moderator">>) {
    const next = { start: p.start ?? null, moderator: p.moderator ?? null, ...change };
    server.run({ cmd: "set_panel", panel: p.id, start: next.start, moderator: next.moderator });
  }

  function setSpeaker(s: Speaker, change: Partial<Pick<Speaker, "role" | "organization">>) {
    const next = { role: s.role ?? null, organization: s.organization ?? null, ...change };
    server.run({ cmd: "set_speaker", speaker: s.id, role: next.role, organization: next.organization });
  }

  function setItem(i: Item, change: Partial<Item>) {
    const next = { ...i, ...change };
    server.run({
      cmd: "set_item",
      item: i.id,
      in_ms: next.in_ms ?? null,
      out_ms: next.out_ms ?? null,
      looping: next.looping ?? false,
      volume: next.volume,
      end_action: next.end_action,
      section: next.section ?? null,
    });
  }

  // Sezione di una pagina web. La scelta del tipo si ricorda qui finché non c'è un
  // selettore da salvare (un selettore vuoto il server lo rifiuta).
  let picked = $state<{ id: string; kind: "none" | "element" | "rect" } | null>(null);
  const sectionKind = $derived(
    it && picked?.id === it.id ? picked.kind : (it?.section?.kind ?? "none"),
  );

  function pickSection(i: Item, kind: string) {
    picked = { id: i.id, kind: kind as "none" | "element" | "rect" };
    if (kind === "none") setItem(i, { section: undefined });
    else if (kind === "rect") setItem(i, { section: { kind: "rect", x: 0, y: 0, w: 1920, h: 1080 } });
    else if (i.section?.kind !== "element") setItem(i, { section: undefined });
  }

  function setSelector(i: Item, input: HTMLInputElement) {
    const selector = input.value.trim();
    setItem(i, { section: selector ? { kind: "element", selector } : undefined });
  }

  function setRect(i: Item, field: "x" | "y" | "w" | "h", input: HTMLInputElement) {
    const cur = i.section?.kind === "rect" ? i.section : { kind: "rect" as const, x: 0, y: 0, w: 1920, h: 1080 };
    const value = Number(input.value);
    if (!Number.isFinite(value)) {
      server.notify("Numero non valido", true);
      input.value = String(cur[field]);
      return;
    }
    setItem(i, { section: { ...cur, [field]: value } as Section });
  }

  function setTime(i: Item, field: "in_ms" | "out_ms", input: HTMLInputElement) {
    const ms = parseTime(input.value);
    if (ms === undefined) {
      server.notify("Tempo non valido: usa m:ss.d o secondi", true);
      input.value = fmt(i[field], true);
      return;
    }
    setItem(i, { [field]: ms });
  }

  /** Invio conferma il campo (il valore si applica al blur). */
  function blurOnEnter(e: KeyboardEvent & { currentTarget: HTMLInputElement }) {
    if (e.key === "Enter") e.currentTarget.blur();
  }
</script>

<section class="inspector">
  {#if !row}
    <p class="muted">Seleziona una riga del rundown.</p>
  {:else}
    <h3>{KIND_NAME[row.kind]}</h3>
    {#if row.kind !== "item"}
      <label>
        Nome
        <input
          value={row.name}
          onchange={(e) => server.run({ cmd: "rename", node: row.id, name: e.currentTarget.value })}
        />
      </label>
    {/if}
    {#if panel}
      <div class="two">
        <label>
          Orario
          <input
            type="time"
            value={panel.start ?? ""}
            onchange={(e) => setPanel(panel, { start: text(e.currentTarget.value) })}
          />
        </label>
        <label>
          Moderatore
          <input
            value={panel.moderator ?? ""}
            onchange={(e) => setPanel(panel, { moderator: text(e.currentTarget.value) })}
          />
        </label>
      </div>
    {/if}
    {#if speaker}
      <div class="two">
        <label>
          Ruolo
          <input value={speaker.role ?? ""} onchange={(e) => setSpeaker(speaker, { role: text(e.currentTarget.value) })} />
        </label>
        <label>
          Organizzazione
          <input
            value={speaker.organization ?? ""}
            onchange={(e) => setSpeaker(speaker, { organization: text(e.currentTarget.value) })}
          />
        </label>
      </div>
    {/if}
    {#if it}
      <p class="file">
        <span class={status(m)}>{SYMBOL[status(m)]}</span>
        {m ? mediaName(m) : it.media}
      </p>
      {#if m?.info?.kind !== "image" && timeline}
        <div class="two">
          <label>
            Inizio
            <input
              placeholder="0:00.0"
              value={it.in_ms != null ? fmt(it.in_ms, true) : ""}
              onchange={(e) => setTime(it, "in_ms", e.currentTarget)}
              onkeydown={blurOnEnter}
            />
          </label>
          <label>
            Fine
            <input
              placeholder={fmt(m?.info?.duration_ms, true)}
              value={it.out_ms != null ? fmt(it.out_ms, true) : ""}
              onchange={(e) => setTime(it, "out_ms", e.currentTarget)}
              onkeydown={blurOnEnter}
            />
          </label>
        </div>
        <p class="muted small">In onda: {fmt(itemDuration(it, m), true)}. Vuoto = dall'inizio / fino alla fine.</p>
        <label class="check">
          <input type="checkbox" checked={it.looping ?? false} onchange={(e) => setItem(it, { looping: e.currentTarget.checked })} />
          Loop
        </label>
        <label>
          Volume {Math.round(it.volume * 100)}%
          <input
            type="range"
            min="0"
            max="2"
            step="0.05"
            value={it.volume}
            onchange={(e) => setItem(it, { volume: Number(e.currentTarget.value) })}
          />
        </label>
      {/if}
      <!-- Senza timeline (un deck) non c'è una fine da regolare. -->
      {#if timeline}
        <label>
          Alla fine
          <select
            value={it.end_action}
            onchange={(e) => setItem(it, { end_action: e.currentTarget.value as Item["end_action"] })}
          >
            <option value="hold">resta l'ultimo frame</option>
            <option value="black">nero</option>
          </select>
        </label>
        <p class="muted small">Le modifiche valgono dal prossimo cue.</p>
      {/if}
      {#if m?.info?.kind === "web"}
        <label>
          Parte della pagina
          <select value={sectionKind} onchange={(e) => pickSection(it, e.currentTarget.value)}>
            <option value="none">pagina intera</option>
            <option value="element">un blocco (selettore CSS)</option>
            <option value="rect">un rettangolo</option>
          </select>
        </label>
        {#if sectionKind === "element"}
          <label>
            Selettore
            <input
              placeholder="#grafico, .tabella, main"
              value={it.section?.kind === "element" ? it.section.selector : ""}
              onchange={(e) => setSelector(it, e.currentTarget)}
              onkeydown={blurOnEnter}
            />
          </label>
          <p class="muted small">Se il blocco non si trova va in onda la pagina intera.</p>
        {:else if sectionKind === "rect" && it.section?.kind === "rect"}
          {@const r = it.section}
          <div class="two">
            <label>X <input type="number" min="0" value={r.x} onchange={(e) => setRect(it, "x", e.currentTarget)} /></label>
            <label>Y <input type="number" min="0" value={r.y} onchange={(e) => setRect(it, "y", e.currentTarget)} /></label>
          </div>
          <div class="two">
            <label>Larghezza <input type="number" min="1" value={r.w} onchange={(e) => setRect(it, "w", e.currentTarget)} /></label>
            <label>Altezza <input type="number" min="1" value={r.h} onchange={(e) => setRect(it, "h", e.currentTarget)} /></label>
          </div>
          <p class="muted small">In punti della pagina, impaginata alla larghezza dell'uscita.</p>
        {/if}
        <p class="muted small">Le modifiche valgono dal prossimo cue.</p>
      {/if}
      {#if m?.info}
        {@const v = m.info.video}
        {@const a = m.info.audio}
        <dl>
          {#if deck}
            <dt>Pagine</dt><dd>{m.info.pages}</dd>
          {:else if m.info.kind === "web"}
            <dt>Tipo</dt><dd>pagina web (video e audio)</dd>
          {:else}
            {#if v}<dt>Video</dt><dd>{v.width}×{v.height} {v.codec}</dd>{/if}
            {#if m.info.duration_ms != null}<dt>Durata file</dt><dd>{fmt(m.info.duration_ms, true)}</dd>{/if}
            <dt>Audio</dt><dd>{a ? `${a.channels} ch, ${a.codec}` : "nessuno"}</dd>
          {/if}
        </dl>
      {/if}
      {#each m?.preflight ?? [] as issue (issue.message)}
        <p class="issue {issue.level}">{SYMBOL[issue.level]} {issue.message}</p>
      {/each}
    {/if}
  {/if}
</section>

<style>
  .inspector {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  h3 {
    margin: 0;
    font-size: 11px;
    letter-spacing: 0.1em;
    text-transform: uppercase;
    color: var(--muted);
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 3px;
    font-size: 12px;
    color: var(--muted);
  }
  label.check {
    flex-direction: row;
    align-items: center;
    color: var(--text);
  }
  .two {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 8px;
  }
  .file {
    margin: 0;
    font-weight: 600;
    word-break: break-all;
  }
  .muted {
    color: var(--muted);
    margin: 0;
  }
  .small {
    font-size: 12px;
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 2px 10px;
    margin: 4px 0 0;
    font-size: 12px;
  }
  dt {
    color: var(--muted);
  }
  dd {
    margin: 0;
  }
  .issue {
    margin: 0;
    font-size: 12px;
  }
</style>

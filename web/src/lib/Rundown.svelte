<script lang="ts">
  // Rundown ad albero: sala → sessione → panel → relatore → contributi. Ogni riga si
  // seleziona, si rinomina (doppio clic), si trascina; i file dal Finder/Explorer cadono
  // su un relatore o su un contributo.
  import { server } from "./server.svelte";
  import { ui } from "./ui.svelte";
  import { uploads } from "./upload.svelte";
  import { CHILD, KIND_NAME, SYMBOL, issues, itemDuration, lengthLabel, status, type Kind, type Row } from "./rundown";
  import type { Command } from "./types/Command";

  const list = $derived(server.rundown.list);
  const pb = $derived(server.playback);

  let fileInput: HTMLInputElement;
  let fileTarget = "";

  async function add(parent: Row | null) {
    const kind: Kind = parent ? CHILD[parent.kind]! : "room";
    if (kind === "item") {
      fileTarget = parent!.id;
      fileInput.click();
      return;
    }
    const name = `Nuov${kind === "room" || kind === "session" ? "a" : "o"} ${KIND_NAME[kind]}`;
    const under = parent?.id ?? "";
    const commands: Record<Exclude<Kind, "item">, Command> = {
      room: { cmd: "add_room", name },
      session: { cmd: "add_session", room: under, name },
      panel: { cmd: "add_panel", session: under, name },
      speaker: { cmd: "add_speaker", panel: under, name },
    };
    const cmd = commands[kind];
    const id = await server.send(cmd).catch(() => undefined);
    if (id) {
      ui.selected = id;
      ui.editing = id;
    }
  }

  function remove(r: Row) {
    const what = r.kind === "item" ? `il contributo «${r.name}»` : `${KIND_NAME[r.kind]} «${r.name}» con tutto il contenuto`;
    if (confirm(`Togliere ${what}?`)) server.run({ cmd: "remove", node: r.id });
  }

  function rename(r: Row, name: string) {
    ui.editing = null;
    if (name.trim() && name.trim() !== r.name) server.run({ cmd: "rename", node: r.id, name });
  }

  function focusEdit(el: HTMLInputElement) {
    el.focus();
    el.select();
  }

  // --- drag & drop ---------------------------------------------------------------------

  function dragStart(e: DragEvent, r: Row) {
    ui.drag = { type: "node", kind: r.kind, id: r.id, parent: r.parent, index: r.index };
    e.dataTransfer!.effectAllowed = "move";
    e.dataTransfer!.setData("text/plain", r.name);
  }

  /** Dove cadrebbe quello che si trascina sopra la riga `r`, o null se non può. */
  function dropMode(e: DragEvent, r: Row): "before" | "into" | null {
    const d = ui.drag;
    const files = e.dataTransfer?.types.includes("Files");
    if (files || d?.type === "media") {
      return r.kind === "speaker" ? "into" : r.kind === "item" ? "before" : null;
    }
    if (d?.type !== "node" || d.id === r.id) return null;
    if (r.kind === d.kind) return "before";
    if (CHILD[r.kind] === d.kind) return "into";
    return null;
  }

  function dragOver(e: DragEvent, r: Row) {
    const mode = dropMode(e, r);
    if (!mode) return;
    e.preventDefault();
    e.dataTransfer!.dropEffect = ui.drag?.type === "node" ? "move" : "copy";
    ui.drop = { id: r.id, mode };
  }

  async function drop(e: DragEvent, r: Row) {
    const mode = dropMode(e, r);
    const d = ui.drag;
    ui.drop = null;
    ui.drag = null;
    if (!mode) return;
    e.preventDefault();
    const speaker = r.kind === "speaker" ? r.id : r.parent;
    const files = [...(e.dataTransfer?.files ?? [])];
    if (files.length) {
      await uploads.addTo(speaker, files);
      return;
    }
    if (d?.type === "media") {
      const id = await server.send({ cmd: "add_item", speaker, media: d.id }).catch(() => undefined);
      if (id && mode === "before") server.run({ cmd: "move", node: id, parent: speaker, index: r.index });
      return;
    }
    if (d?.type !== "node") return;
    if (mode === "into") {
      server.run({ cmd: "move", node: d.id, parent: r.id, index: 1_000_000 });
    } else {
      // Il server toglie e poi inserisce: nello stesso genitore, da sopra, si scala di uno.
      const index = d.parent === r.parent && d.index < r.index ? r.index - 1 : r.index;
      server.run({ cmd: "move", node: d.id, parent: r.parent, index });
    }
  }

  async function filesPicked() {
    const files = [...(fileInput.files ?? [])];
    fileInput.value = "";
    await uploads.addTo(fileTarget, files);
  }
</script>

<input type="file" multiple hidden bind:this={fileInput} onchange={filesPicked} />

<div class="rundown" role="tree">
  {#each list as r (r.id)}
    <div
      class="row {r.kind}"
      class:selected={ui.selected === r.id}
      class:on-air={pb.on_air === r.id}
      class:cued={pb.cued === r.id}
      class:drop-before={ui.drop?.id === r.id && ui.drop.mode === "before"}
      class:drop-into={ui.drop?.id === r.id && ui.drop.mode === "into"}
      style:--depth={r.depth}
      role="treeitem"
      aria-selected={ui.selected === r.id}
      tabindex="-1"
      draggable={ui.editing !== r.id}
      onclick={() => (ui.selected = r.id)}
      ondblclick={() => (r.kind === "item" ? server.run({ cmd: "cue", item: r.id }) : (ui.editing = r.id))}
      ondragstart={(e) => dragStart(e, r)}
      ondragover={(e) => dragOver(e, r)}
      ondragleave={() => ui.drop?.id === r.id && (ui.drop = null)}
      ondrop={(e) => drop(e, r)}
      ondragend={() => ui.endDrag()}
      onkeydown={() => {}}
    >
      {#if r.kind === "item"}
        {@const it = r.node}
        {@const m = r.media}
        {@const st = status(m)}
        {#if m?.info?.video}
          <img class="thumb" src={`/thumbs/${m.id}.jpg`} alt="" loading="lazy" />
        {:else}
          <span class="thumb empty">{m?.info?.kind === "web" ? "🌐" : "♪"}</span>
        {/if}
        <span class="status {st}" title={issues(m)}>{SYMBOL[st]}</span>
        <span class="name">{r.name}</span>
        <span class="flags">
          {#if it.in_ms != null || it.out_ms != null}<span title="inizio/fine">✂</span>{/if}
          {#if it.looping}<span title="loop">⟲</span>{/if}
          {#if it.end_action === "black"}<span title="nero alla fine">■</span>{/if}
          {#if it.volume !== 1}<span title="volume">{Math.round(it.volume * 100)}%</span>{/if}
        </span>
        <span class="dur">{lengthLabel(m, itemDuration(it, m))}</span>
        {#if pb.on_air === r.id}<span class="badge air">ONAIR</span>{/if}
        {#if pb.cued === r.id}<span class="badge cue">PRONTO</span>{/if}
      {:else}
        {#if r.kind === "room"}<span class="kind">SALA</span>{/if}
        {#if r.kind === "panel" && r.node.start}
          <span class="time">{r.node.start}</span>
        {/if}
        {#if ui.editing === r.id}
          <input
            class="edit"
            value={r.name}
            use:focusEdit
            onkeydown={(e) => {
              e.stopPropagation();
              if (e.key === "Enter") rename(r, e.currentTarget.value);
              if (e.key === "Escape") ui.editing = null;
            }}
            onblur={(e) => rename(r, e.currentTarget.value)}
          />
        {:else}
          <span class="name">{r.name}</span>
        {/if}
        {#if r.kind === "panel" && r.node.moderator}
          <span class="sub">mod. {r.node.moderator}</span>
        {/if}
        {#if r.kind === "speaker"}
          <span class="sub">{[r.node.role, r.node.organization].filter(Boolean).join(", ")}</span>
        {/if}
      {/if}
      <span class="actions">
        {#if CHILD[r.kind]}
          <button title={`Aggiungi ${KIND_NAME[CHILD[r.kind]!]}`} onclick={(e) => (e.stopPropagation(), add(r))}>
            +{r.kind === "speaker" ? " file" : ""}
          </button>
        {/if}
        <button title="Togli" onclick={(e) => (e.stopPropagation(), remove(r))}>✕</button>
      </span>
    </div>
  {/each}
  <button class="add-room" onclick={() => add(null)}>+ sala</button>
  {#if list.length === 0}
    <p class="hint">Rundown vuoto: aggiungi una sala, poi sessioni, panel e relatori. Trascina i file sui relatori.</p>
  {/if}
</div>

<style>
  .rundown {
    display: flex;
    flex-direction: column;
    gap: 1px;
    padding: 6px 0 24px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 30px;
    padding: 2px 8px 2px calc(10px + var(--depth) * 18px);
    border-radius: 6px;
    cursor: default;
    position: relative;
    border: 1px solid transparent;
  }
  .row:hover {
    background: var(--hover);
  }
  .row.selected {
    background: var(--selected);
    border-color: var(--accent-dim);
  }
  .row.cued {
    box-shadow: inset 3px 0 0 var(--cue);
  }
  .row.on-air {
    background: var(--air-bg);
    box-shadow: inset 3px 0 0 var(--air);
  }
  .row.drop-before::before {
    content: "";
    position: absolute;
    left: calc(10px + var(--depth) * 18px);
    right: 8px;
    top: -2px;
    height: 3px;
    border-radius: 2px;
    background: var(--accent);
  }
  .row.drop-into {
    outline: 2px dashed var(--accent);
  }
  .room {
    margin-top: 8px;
    font-weight: 700;
    font-size: 15px;
  }
  .session {
    font-weight: 600;
    color: var(--text-strong);
  }
  .panel .name {
    font-weight: 600;
  }
  .speaker .name {
    font-weight: 500;
  }
  .item {
    min-height: 44px;
  }
  .kind {
    font-size: 10px;
    letter-spacing: 0.08em;
    color: var(--muted);
  }
  .time {
    font-variant-numeric: tabular-nums;
    color: var(--accent);
    font-weight: 600;
  }
  .sub {
    color: var(--muted);
    font-size: 12px;
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .item .name {
    flex: 1;
  }
  .thumb {
    width: 64px;
    height: 36px;
    object-fit: cover;
    border-radius: 3px;
    background: #000;
    flex: none;
  }
  .thumb.empty {
    display: grid;
    place-items: center;
    color: var(--muted);
  }
  .status {
    width: 14px;
    text-align: center;
  }
  .flags {
    display: flex;
    gap: 6px;
    color: var(--muted);
    font-size: 12px;
  }
  .dur {
    font-variant-numeric: tabular-nums;
    color: var(--text-strong);
    min-width: 44px;
    text-align: right;
  }
  .badge {
    font-size: 10px;
    font-weight: 700;
    letter-spacing: 0.06em;
    padding: 2px 6px;
    border-radius: 4px;
  }
  .badge.air {
    background: var(--air);
    color: white;
  }
  .badge.cue {
    background: var(--cue);
    color: #04140c;
  }
  .actions {
    display: none;
    gap: 4px;
    margin-left: auto;
  }
  .item .actions {
    margin-left: 0;
  }
  .row:hover .actions,
  .row.selected .actions {
    display: flex;
  }
  .actions button {
    padding: 1px 7px;
    font-size: 12px;
  }
  .edit {
    font: inherit;
    padding: 2px 6px;
    min-width: 220px;
  }
  .add-room {
    align-self: flex-start;
    margin: 10px 10px 0;
  }
  .hint {
    color: var(--muted);
    padding: 0 12px;
  }
</style>

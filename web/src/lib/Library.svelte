<script lang="ts">
  // Libreria dei media: si trascinano sui relatori; quelli non usati si possono togliere.
  // I file trascinati qui entrano solo in libreria.
  import { server } from "./server.svelte";
  import { ui } from "./ui.svelte";
  import { uploads } from "./upload.svelte";
  import { SYMBOL, issues, lengthLabel, mediaName, status } from "./rundown";

  const project = $derived(server.project!);
  const used = $derived(
    new Set(server.rundown.list.flatMap((r) => (r.kind === "item" ? [r.node.media] : []))),
  );
  let over = $state(false);
  let address = $state("");

  function addWeb(e: SubmitEvent) {
    e.preventDefault();
    const url = address.trim();
    // Un errore (indirizzo non valido) appare già come avviso.
    if (url) server.send({ cmd: "add_web", url }).then(() => (address = ""), () => {});
  }

  function drop(e: DragEvent) {
    over = false;
    const files = [...(e.dataTransfer?.files ?? [])];
    if (!files.length) return;
    e.preventDefault();
    uploads.library(files);
  }
</script>

<section
  class="library"
  class:over
  aria-label="Libreria"
  ondragover={(e) => {
    if (e.dataTransfer?.types.includes("Files")) {
      e.preventDefault();
      over = true;
    }
  }}
  ondragleave={() => (over = false)}
  ondrop={drop}
>
  <h3>Libreria <span class="muted">{project.media.length}</span></h3>
  {#each uploads.list as u (u.id)}
    <div class="upload">
      <span class="name">{u.name}</span>
      <span class="muted">{u.phase === "invio" ? `${Math.round((100 * u.sent) / Math.max(1, u.total))}%` : "analisi…"}</span>
      <progress max={u.total} value={u.phase === "invio" ? u.sent : u.total}></progress>
    </div>
  {/each}
  {#each project.media as m (m.id)}
    <div
      class="media"
      draggable="true"
      role="listitem"
      ondragstart={(e) => {
        ui.drag = { type: "media", id: m.id };
        e.dataTransfer!.effectAllowed = "copy";
        e.dataTransfer!.setData("text/plain", mediaName(m));
      }}
      ondragend={() => ui.endDrag()}
      title={issues(m)}
    >
      <span class={status(m)}>{SYMBOL[status(m)]}</span>
      <span class="name">{mediaName(m)}</span>
      <span class="muted">{lengthLabel(m, m.info?.duration_ms)}</span>
      {#if !used.has(m.id)}
        <button
          title="Togli dalla libreria (e dal disco)"
          onclick={() =>
            confirm(m.file ? `Togliere ${m.file} dal progetto e dal disco?` : `Togliere ${m.source} dal progetto?`) &&
            server.run({ cmd: "remove", node: m.id })}
          >✕</button
        >
      {/if}
    </div>
  {:else}
    <p class="muted">Trascina qui i file, o direttamente su un relatore.</p>
  {/each}
  <form class="web" onsubmit={addWeb}>
    <input type="url" placeholder="https://… pagina web" bind:value={address} aria-label="Indirizzo di una pagina web" />
    <button type="submit" disabled={!address.trim()}>Aggiungi pagina</button>
  </form>

</section>

<style>
  .library {
    border-top: 1px solid var(--line);
    padding: 10px 12px 16px;
    min-height: 80px;
  }
  .library.over {
    outline: 2px dashed var(--accent);
    outline-offset: -4px;
  }
  h3 {
    margin: 0 0 6px;
    font-size: 11px;
    letter-spacing: 0.1em;
    text-transform: uppercase;
  }
  .media,
  .upload {
    display: flex;
    gap: 8px;
    align-items: center;
    padding: 3px 4px;
    border-radius: 4px;
    font-size: 13px;
  }
  .media:hover {
    background: var(--hover);
  }
  .name {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .muted {
    color: var(--muted);
  }
  .media button {
    padding: 0 6px;
    font-size: 11px;
  }
  .web {
    display: flex;
    gap: 6px;
    margin-top: 8px;
  }
  .web input {
    flex: 1;
    min-width: 0;
  }
  progress {
    width: 80px;
  }
</style>

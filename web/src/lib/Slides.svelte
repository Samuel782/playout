<script lang="ts">
  // Slide in onda: avanti, indietro e griglia delle miniature. Compare sotto i monitor
  // solo quando in onda c'è un deck.
  import { server } from "./server.svelte";
  import { itemRow } from "./rundown";

  // Valori semplici: il playback arriva 4 volte al secondo, ma la pagina cambia di rado.
  const page = $derived(server.playback.slide?.page ?? 0);
  const pages = $derived(server.playback.slide?.pages ?? 0);
  const onAirId = $derived(server.playback.on_air);
  const media = $derived(itemRow(server.rundown, onAirId)?.media);

  let grid = $state<HTMLElement>();

  // La pagina corrente resta in vista. Si scorre solo la griglia, non tutta la colonna.
  $effect(() => {
    const current = grid?.children[page - 1] as HTMLElement | undefined;
    if (!grid || !current) return;
    const top = current.offsetTop - grid.offsetTop;
    const bottom = top + current.offsetHeight;
    if (top < grid.scrollTop) grid.scrollTop = top;
    else if (bottom > grid.scrollTop + grid.clientHeight) grid.scrollTop = bottom - grid.clientHeight;
  });
</script>

{#if page && media}
  <section class="slides">
    <header>
      <button disabled={page <= 1} onclick={() => server.run({ cmd: "turn", delta: -1 })}>◀ <kbd>←</kbd></button>
      <button disabled={page >= pages} onclick={() => server.run({ cmd: "turn", delta: 1 })}><kbd>→</kbd> ▶</button>
    </header>
    <div class="grid" bind:this={grid}>
      {#each Array.from({ length: pages }, (_, i) => i) as i (`${media.id}/${i}`)}
        <button
          class:current={i + 1 === page}
          aria-label={`slide ${i + 1}`}
          aria-current={i + 1 === page}
          onclick={() => server.run({ cmd: "page", page: i + 1 })}
        >
          <!-- Senza miniatura (progetto da riverificare) resta il numero. -->
          <img src={`/pages/${media.id}/${i + 1}.jpg`} alt="" loading="lazy" onerror={(e) => ((e.currentTarget as HTMLImageElement).style.visibility = "hidden")} />
          <span>{i + 1}</span>
        </button>
      {/each}
    </div>
  </section>
{/if}

<style>
  .slides {
    margin-top: 14px;
  }
  header {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 8px;
    margin-bottom: 8px;
  }
  header button {
    padding: 8px;
  }
  kbd {
    font: 10px ui-monospace, monospace;
    opacity: 0.6;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(84px, 1fr));
    gap: 6px;
    max-height: 26vh;
    overflow: auto;
  }
  .grid button {
    position: relative;
    padding: 0;
    aspect-ratio: 16 / 9;
    background: #000;
    overflow: hidden;
    border-width: 2px;
  }
  .grid button.current {
    border-color: var(--air);
  }
  .grid img {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .grid span {
    position: absolute;
    left: 0;
    bottom: 0;
    padding: 0 5px;
    font-size: 10px;
    background: #000a;
    color: white;
  }
</style>

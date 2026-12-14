<script lang="ts">
  // Pulsanti di regia. Le stesse azioni sono sulla tastiera (vedi App).
  import { server } from "./server.svelte";

  const pb = $derived(server.playback);
</script>

<div class="transport">
  <button class="take" disabled={!pb.cued} onclick={() => server.run({ cmd: "take" })}>
    TAKE <kbd>Spazio</kbd>
  </button>
  <button onclick={() => server.run({ cmd: "next" })}>NEXT <kbd>N</kbd></button>
  {#if pb.paused || pb.black}
    <button disabled={!pb.on_air} onclick={() => server.run({ cmd: "resume" })}>RIPRENDI <kbd>P</kbd></button>
  {:else}
    <button disabled={!pb.on_air || !!pb.slide} onclick={() => server.run({ cmd: "pause" })}>PAUSA <kbd>P</kbd></button>
  {/if}
  <button disabled={pb.black} onclick={() => server.run({ cmd: "black" })}>NERO <kbd>B</kbd></button>
  <button class="stop" disabled={!pb.on_air} onclick={() => server.run({ cmd: "stop" })}>STOP <kbd>Esc</kbd></button>
  <label class="auto" title="A fine clip prepara da solo il contributo successivo">
    <input
      type="checkbox"
      checked={pb.auto_next}
      onchange={(e) => server.run({ cmd: "auto_next", on: e.currentTarget.checked })}
    />
    NEXT automatico
  </label>
</div>

<style>
  .transport {
    display: grid;
    grid-template-columns: repeat(4, 1fr);
    gap: 8px;
    margin-top: 14px;
  }
  button {
    padding: 12px 6px;
    font-weight: 700;
    letter-spacing: 0.04em;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 3px;
  }
  .take {
    grid-column: 1 / -1;
    background: var(--air);
    border-color: var(--air);
    color: white;
    font-size: 20px;
    padding: 14px;
  }
  .take:disabled {
    background: var(--air-bg);
    color: var(--muted);
  }
  .stop {
    border-color: var(--air);
  }
  kbd {
    font: 10px ui-monospace, monospace;
    opacity: 0.6;
    font-weight: 400;
  }
  .auto {
    grid-column: 1 / -1;
    display: flex;
    gap: 6px;
    align-items: center;
    color: var(--muted);
    font-size: 13px;
  }
</style>

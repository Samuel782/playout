<script lang="ts">
  // Preview (contributo pronto) e program (uscita vera, in piccolo), con il timer del
  // contributo in onda.
  import { server } from "./server.svelte";
  import { fmt, itemRow, mediaName } from "./rundown";

  let { now }: { now: number } = $props();

  const pb = $derived(server.playback);
  // Dagli id: il playback arriva 4 volte al secondo, ma gli id cambiano di rado.
  const cuedId = $derived(pb.cued);
  const onAirId = $derived(pb.on_air);
  const cued = $derived(itemRow(server.rundown, cuedId)?.media);
  const onAir = $derived(itemRow(server.rundown, onAirId)?.media);
  const pos = $derived(server.position(now));
  const dur = $derived(pb.on_air ? pb.duration_ms : null);
  const left = $derived(dur != null && pos != null ? dur - pos : null);
  const ending = $derived(left != null && left <= 10_000 && !pb.black);
  // Se il flusso si interrompe (server riavviato), si riprova ogni secondo.
  let programOk = $state(true);
  let programSrc = $state("/program.mjpg");
  function programError() {
    programOk = false;
    setTimeout(() => {
      programSrc = `/program.mjpg?t=${Date.now()}`;
      programOk = true;
    }, 1000);
  }

  function seek(e: MouseEvent) {
    if (dur == null) return;
    const el = e.currentTarget as HTMLElement;
    const x = (e.clientX - el.getBoundingClientRect().left) / el.clientWidth;
    server.run({ cmd: "seek", ms: Math.round(Math.max(0, Math.min(1, x)) * dur) });
  }
</script>

<div class="monitors">
  <figure class="mon">
    <figcaption><span class="tag cue">PREVIEW</span> {cued ? mediaName(cued) : "—"}</figcaption>
    <div class="screen">
      {#if cued?.info?.video}
        <img src={`/thumbs/${cued.id}.jpg`} alt="" />
      {:else}
        <span class="none">{cued?.info?.kind === "web" ? "pagina web" : pb.cued ? "audio" : "niente pronto"}</span>
      {/if}
    </div>
  </figure>
  <figure class="mon">
    <figcaption>
      <span class="tag air">PROGRAM</span>
      {onAir ? mediaName(onAir) : "—"}
      {#if pb.black}<span class="state">NERO</span>{:else if pb.paused}<span class="state">PAUSA</span>{/if}
    </figcaption>
    <div class="screen program">
      {#if programOk}
        <img src={programSrc} alt="" onerror={programError} />
      {:else}
        <span class="none">anteprima non disponibile</span>
      {/if}
    </div>
  </figure>
</div>

<div class="timer" class:ending>
  <div class="t">
    <span class="lbl">TRASCORSO</span>
    <span class="big">{fmt(pb.on_air ? pos : null, true)}</span>
  </div>
  <div class="t right">
    {#if pb.slide}
      <span class="lbl">SLIDE</span>
      <span class="big">{pb.slide.page} / {pb.slide.pages}</span>
    {:else}
      <span class="lbl">RIMANENTE</span>
      <span class="big">{left != null ? "-" + fmt(Math.max(0, left), true) : "–:––"}</span>
    {/if}
  </div>
</div>
{#if !pb.on_air || pb.can_seek}
  <div
    class="bar"
    role="slider"
    tabindex="-1"
    aria-label="posizione"
    aria-valuenow={pos ?? 0}
    onclick={seek}
    onkeydown={() => {}}
    title="Clic per saltare"
  >
    <div style:width={dur ? `${(100 * (pos ?? 0)) / dur}%` : "0"}></div>
  </div>
{/if}

<style>
  .monitors {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 10px;
  }
  .mon {
    margin: 0;
    min-width: 0;
  }
  figcaption {
    display: flex;
    gap: 6px;
    align-items: center;
    font-size: 12px;
    margin-bottom: 4px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .tag {
    font-weight: 700;
    font-size: 10px;
    letter-spacing: 0.08em;
    padding: 2px 6px;
    border-radius: 4px;
  }
  .tag.cue {
    background: var(--cue);
    color: #04140c;
  }
  .tag.air {
    background: var(--air);
    color: white;
  }
  .state {
    margin-left: auto;
    font-weight: 700;
    color: var(--warn);
  }
  .screen {
    aspect-ratio: 16 / 9;
    background: #000;
    border-radius: 6px;
    overflow: hidden;
    display: grid;
    place-items: center;
    border: 2px solid var(--cue-dim);
  }
  .screen.program {
    border-color: var(--air);
  }
  .screen img {
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .none {
    color: var(--muted);
    font-size: 12px;
  }
  .timer {
    display: flex;
    justify-content: space-between;
    margin-top: 12px;
  }
  .t {
    display: flex;
    flex-direction: column;
  }
  .t.right {
    align-items: flex-end;
  }
  .lbl {
    font-size: 10px;
    letter-spacing: 0.1em;
    color: var(--muted);
  }
  .big {
    font-size: 34px;
    font-weight: 700;
    font-variant-numeric: tabular-nums;
    line-height: 1.1;
  }
  .ending .right .big {
    color: var(--air);
  }
  .bar {
    height: 10px;
    background: var(--hover);
    border-radius: 5px;
    overflow: hidden;
    margin-top: 6px;
    cursor: pointer;
  }
  .bar div {
    height: 100%;
    background: var(--air);
  }
</style>

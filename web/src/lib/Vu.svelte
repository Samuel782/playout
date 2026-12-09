<script lang="ts">
  // VU del program: picco per canale, da -60 a 0 dBFS.
  import { server } from "./server.svelte";

  // La parte spenta copre la scala colorata da destra.
  const off = (db: number) => `${100 - Math.max(0, Math.min(100, ((db + 60) / 60) * 100))}%`;
</script>

<div class="vu" title="Livello audio del program">
  {#each server.levels.peak as db, i (i)}
    <div class="ch lit"><div class="off" style:width={off(db)}></div></div>
  {:else}
    <div class="ch"></div>
    <div class="ch"></div>
  {/each}
</div>

<style>
  .vu {
    display: flex;
    flex-direction: column;
    gap: 3px;
    margin-top: 12px;
  }
  .ch {
    height: 6px;
    background: var(--hover);
    border-radius: 3px;
    overflow: hidden;
    display: flex;
    justify-content: flex-end;
  }
  .ch.lit {
    background: linear-gradient(90deg, var(--cue) 0 75%, var(--warn) 75% 90%, var(--air) 90%);
  }
  .off {
    height: 100%;
    background: var(--hover);
    transition: width 80ms linear;
  }
</style>

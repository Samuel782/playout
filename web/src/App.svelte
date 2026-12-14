<script lang="ts">
  // UI operatore (ruolo Regia): rundown a sinistra, monitor e pulsanti a destra.
  import { onMount } from "svelte";
  import Inspector from "./lib/Inspector.svelte";
  import Library from "./lib/Library.svelte";
  import Monitors from "./lib/Monitors.svelte";
  import Rundown from "./lib/Rundown.svelte";
  import Slides from "./lib/Slides.svelte";
  import Transport from "./lib/Transport.svelte";
  import Vu from "./lib/Vu.svelte";
  import { server } from "./lib/server.svelte";
  import { ui } from "./lib/ui.svelte";

  let now = $state(performance.now());
  let clock = $state(new Date());

  // Il timer corre a ogni frame solo mentre una clip va davvero.
  const running = $derived(server.playback.on_air != null && !server.playback.paused && !server.playback.black);
  $effect(() => {
    if (!running) return;
    now = performance.now();
    let frame = requestAnimationFrame(function tick(t) {
      now = t;
      frame = requestAnimationFrame(tick);
    });
    return () => cancelAnimationFrame(frame);
  });

  onMount(() => {
    server.connect();
    const timer = setInterval(() => (clock = new Date()), 1000);
    return () => clearInterval(timer);
  });

  /** Scorciatoie di regia. Nei campi di testo la tastiera resta al campo. */
  function key(e: KeyboardEvent) {
    const t = e.target as HTMLElement;
    if (t.closest("input, textarea, select") || e.metaKey || e.ctrlKey || e.altKey) return;
    const pb = server.playback;
    const list = server.rundown.list;
    const at = list.findIndex((r) => r.id === ui.selected);
    const select = (i: number) => {
      const r = list[Math.max(0, Math.min(list.length - 1, i))];
      if (!r) return;
      ui.selected = r.id;
      document.querySelector(`[aria-selected="true"]`)?.scrollIntoView({ block: "nearest" });
    };
    // Frecce e pagine (i tasti dei telecomandi) sfogliano le slide in onda.
    const turn = (delta: number) => (pb.slide ? () => server.run({ cmd: "turn", delta }) : undefined);
    const actions: Record<string, (() => void) | undefined> = {
      ArrowLeft: turn(-1),
      ArrowRight: turn(1),
      PageUp: turn(-1),
      PageDown: turn(1),
      " ": () => server.run({ cmd: "take" }),
      n: () => server.run({ cmd: "next" }),
      Escape: () => server.run({ cmd: "stop" }),
      // Le slide non si mettono in pausa: P serve solo a tornare dal nero (e se non sono in
      // nero non fa niente, anche quando lo stato non è ancora arrivato).
      p: () => server.run({ cmd: pb.slide || pb.paused || pb.black ? "resume" : "pause" }),
      b: () => server.run({ cmd: "black" }),
      ArrowDown: () => select(at + 1),
      ArrowUp: () => select(at < 0 ? list.length - 1 : at - 1),
      Enter: () => {
        const r = list[at];
        if (r?.kind === "item") server.run({ cmd: "cue", item: r.id });
        else if (r) ui.editing = r.id;
      },
    };
    const action = actions[e.key.length === 1 ? e.key.toLowerCase() : e.key];
    if (action) {
      e.preventDefault();
      // Tenendo premuto si ripetono solo le frecce.
      if (!e.repeat || e.key.startsWith("Arrow")) action();
    }
  }
</script>

<svelte:window onkeydown={key} />

{#if server.project}
  <div class="app">
    <header>
      <strong>{server.project.name}</strong>
      <span class="muted">{server.project.format.width}×{server.project.format.height} {server.project.format.fps}p</span>
      <span class="spacer"></span>
      <span class="clock">{clock.toLocaleTimeString("it-IT")}</span>
      <span class="conn" class:on={server.connected} title={server.connected ? "collegato" : "scollegato"}></span>
    </header>
    <main>
      <div class="left">
        <div class="scroll"><Rundown /></div>
        <Library />
      </div>
      <aside>
        <Monitors {now} />
        <Slides />
        <Transport />
        <Vu />
        <div class="sep"></div>
        <Inspector />
      </aside>
    </main>
    {#if !server.connected}
      <div class="offline">Server scollegato: riprovo…</div>
    {/if}
  </div>
{:else}
  <div class="loading">{server.connected ? "Carico il progetto…" : "Collego il server…"}</div>
{/if}

<div class="notices">
  {#each server.notices as n (n.id)}
    <div class="notice" class:error={n.error}>{n.text}</div>
  {/each}
</div>

<style>
  .app {
    height: 100vh;
    display: grid;
    grid-template-rows: auto 1fr;
  }
  header {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 8px 14px;
    border-bottom: 1px solid var(--line);
    background: var(--panel);
  }
  .spacer {
    flex: 1;
  }
  .muted {
    color: var(--muted);
  }
  .clock {
    font-variant-numeric: tabular-nums;
    font-weight: 600;
    font-size: 16px;
  }
  .conn {
    width: 10px;
    height: 10px;
    border-radius: 50%;
    background: var(--air);
  }
  .conn.on {
    background: var(--cue);
  }
  main {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(380px, 34%);
    min-height: 0;
  }
  .left {
    display: grid;
    grid-template-rows: 1fr auto;
    min-height: 0;
    max-height: 100%;
  }
  .scroll {
    overflow: auto;
    min-height: 0;
  }
  .left :global(.library) {
    max-height: 30vh;
    overflow: auto;
  }
  aside {
    border-left: 1px solid var(--line);
    background: var(--panel);
    padding: 12px 14px;
    overflow: auto;
  }
  .sep {
    border-top: 1px solid var(--line);
    margin: 14px 0 10px;
  }
  .offline {
    position: fixed;
    inset: auto 0 0 0;
    background: var(--air);
    color: white;
    text-align: center;
    padding: 6px;
    font-weight: 600;
  }
  .loading {
    height: 100vh;
    display: grid;
    place-items: center;
    color: var(--muted);
  }
  .notices {
    position: fixed;
    right: 14px;
    bottom: 14px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    max-width: 420px;
    z-index: 10;
  }
  .notice {
    background: var(--panel);
    border: 1px solid var(--line);
    border-radius: 8px;
    padding: 8px 12px;
    box-shadow: 0 6px 20px #0008;
  }
  .notice.error {
    border-color: var(--air);
  }
</style>

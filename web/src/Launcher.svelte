<script lang="ts">
  // Pagina iniziale dell'app desktop: scelta del progetto (o creazione) e delle uscite.
  // Poi la finestra passa alla UI operatore servita dal server.
  import { onMount } from "svelte";
  import { invoke } from "./lib/tauri";

  type Screen = { index: number; name: string; width: number; height: number };
  type StartInfo = { recent: string | null; format: string; ndi_name: string };

  // Formati proposti; quello della configurazione si aggiunge se manca.
  const PRESETS = ["1080p25", "1080p30", "1080p50", "1080p60", "2160p25", "2160p30", "2160p50", "2160p60"];

  let dir = $state("");
  let screens = $state<Screen[]>([]);
  let screen = $state<number | null>(null);
  let windowed = $state(false);
  let ndiOn = $state(false);
  let ndiName = $state("Playout");
  let lan = $state(false);
  let busy = $state(false);
  let error = $state("");
  let creating = $state(false);
  let newName = $state("");
  let newFormat = $state("");
  const formats = $derived(PRESETS.includes(newFormat) || !newFormat ? PRESETS : [newFormat, ...PRESETS]);

  onMount(async () => {
    const [info, list] = await Promise.all([invoke<StartInfo>("start_info"), invoke<Screen[]>("screens")]);
    dir = info.recent ?? "";
    ndiName = info.ndi_name;
    newFormat = info.format;
    screens = list;
    // Di default l'uscita va sul secondo schermo, se c'è; altrimenti finestra di prova.
    if (screens.length > 1) screen = screens[1].index;
    else if (screens.length === 1) {
      screen = screens[0].index;
      windowed = true;
    }
  });

  async function choose() {
    const picked = await invoke<string | null>("pick_folder");
    if (picked) dir = picked;
  }

  async function create() {
    error = "";
    const parent = await invoke<string | null>("pick_folder");
    if (!parent) return;
    try {
      dir = await invoke<string>("create_project", { parent, name: newName, format: newFormat });
      creating = false;
    } catch (e) {
      error = String(e);
    }
  }

  async function open() {
    error = "";
    busy = true;
    try {
      const url = await invoke<string>("open_project", {
        dir,
        options: { screen, windowed, ndi: ndiOn ? ndiName : null, lan },
      });
      location.replace(url);
    } catch (e) {
      error = String(e);
      busy = false;
    }
  }
</script>

<div class="launcher">
  <h1><span class="dot"></span> Playout</h1>

  <section>
    <h2>Progetto</h2>
    <div class="row">
      <input class="path" bind:value={dir} placeholder="Cartella del progetto (evento.playout)" />
      <button onclick={choose}>Scegli…</button>
    </div>
    {#if creating}
      <div class="row">
        <input bind:value={newName} placeholder="Nome dell'evento" />
        <select bind:value={newFormat}>
          {#each formats as f (f)}<option>{f}</option>{/each}
        </select>
        <button disabled={!newName.trim()} onclick={create}>Crea in…</button>
        <button onclick={() => (creating = false)}>Annulla</button>
      </div>
    {:else}
      <button class="link" onclick={() => (creating = true)}>+ Nuovo progetto</button>
    {/if}
  </section>

  <section>
    <h2>Uscite</h2>
    <label>
      Uscita video
      <select bind:value={screen}>
        <option value={null}>nessuna finestra (solo NDI)</option>
        {#each screens as s (s.index)}
          <option value={s.index}>{s.index + 1}: {s.name} ({s.width}×{s.height})</option>
        {/each}
      </select>
    </label>
    <label class="check"><input type="checkbox" bind:checked={windowed} disabled={screen === null} /> finestra normale (prove)</label>
    <label class="check"><input type="checkbox" bind:checked={ndiOn} /> NDI</label>
    {#if ndiOn}<input bind:value={ndiName} placeholder="Nome NDI" />{/if}
    <label class="check"><input type="checkbox" bind:checked={lan} /> altri operatori dalla rete locale</label>
  </section>

  {#if error}<p class="error">{error}</p>{/if}
  <button class="open" disabled={!dir || busy || (screen === null && !ndiOn)} onclick={open}>
    {busy ? "Apro…" : "Apri"}
  </button>
</div>

<style>
  .launcher {
    max-width: 640px;
    margin: 8vh auto;
    padding: 0 24px;
    display: flex;
    flex-direction: column;
    gap: 22px;
  }
  h1 {
    margin: 0;
    display: flex;
    align-items: center;
    gap: 10px;
    font-size: 26px;
  }
  .dot {
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: var(--air);
  }
  h2 {
    font-size: 11px;
    letter-spacing: 0.1em;
    text-transform: uppercase;
    color: var(--muted);
    margin: 0 0 8px;
  }
  section {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .row {
    display: flex;
    gap: 8px;
  }
  .path {
    flex: 1;
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    color: var(--muted);
    font-size: 13px;
  }
  label.check {
    flex-direction: row;
    align-items: center;
    gap: 8px;
    color: var(--text);
  }
  .link {
    align-self: flex-start;
    background: none;
    border: none;
    color: var(--accent);
    padding: 0;
  }
  .open {
    background: var(--air);
    border-color: var(--air);
    color: white;
    font-weight: 700;
    font-size: 16px;
    padding: 12px;
  }
  .error {
    margin: 0;
  }
</style>

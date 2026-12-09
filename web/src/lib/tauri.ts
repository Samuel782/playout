// Ponte verso l'app desktop (Tauri), solo nella pagina iniziale dell'app.

type Tauri = { core: { invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> } };

const tauri = (window as unknown as { __TAURI__?: Tauri }).__TAURI__;

/** Siamo nella pagina iniziale dell'app desktop (non nella UI servita dal server)? */
export const inLauncher =
  tauri != null && (location.protocol === "tauri:" || location.hostname === "tauri.localhost" || import.meta.env.DEV);

export function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!tauri) return Promise.reject(new Error("non siamo nell'app desktop"));
  return tauri.core.invoke<T>(cmd, args);
}

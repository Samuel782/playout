import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// In sviluppo (`npm run dev`) le chiamate vanno al server di `playout serve`.
const server = "http://127.0.0.1:7480";

export default defineConfig({
  plugins: [svelte()],
  server: {
    proxy: {
      "/ws": { target: server, ws: true },
      "/media": server,
      "/thumbs": server,
      "/pages": server,
      "/program.mjpg": server,
      "/program.jpg": server,
    },
  },
  build: { outDir: "dist", emptyOutDir: true, chunkSizeWarningLimit: 600 },
});

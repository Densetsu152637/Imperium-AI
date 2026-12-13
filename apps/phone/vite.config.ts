import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

// Tauri serves the dev build from this port. `TAURI_DEV_HOST` is set by `tauri android dev` and
// `tauri ios dev` so a device or emulator can reach the dev server on the host. The port differs
// from the desktop app's (1420) so both can run at once.
const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1421,
    strictPort: true,
    host: host || false,
    hmr: host ? { protocol: "ws", host, port: 1422 } : undefined,
  },
  build: { target: "es2021", outDir: "dist", emptyOutDir: true },
});

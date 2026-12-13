import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri mobile dev would need TAURI_DEV_HOST; the spike only ships production builds.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  build: { target: "es2021", outDir: "dist", emptyOutDir: true },
});

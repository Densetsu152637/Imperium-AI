import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";

/**
 * The Markdown preview's parse worker (src/editor/preview/worker.ts) has no `document`: the HTML
 * entity decoder's browser build needs one, so the worker takes its DOM-free build (the package's
 * own `worker` export).
 */
function workerEntities(): Plugin {
  return {
    name: "worker-entities",
    enforce: "pre",
    async resolveId(source, importer, options) {
      if (source !== "decode-named-character-reference") return null;
      const resolved = await this.resolve(source, importer, { ...options, skipSelf: true });
      return resolved ? { ...resolved, id: resolved.id.replace(/index\.dom\.js$/, "index.js") } : null;
    },
  };
}

// Tauri serves the dev build from this fixed port (see src-tauri/tauri.conf.json).
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  build: { target: "es2022", outDir: "dist" },
  worker: { format: "es", plugins: () => [workerEntities()] },
});

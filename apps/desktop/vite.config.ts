import { createRequire } from "node:module";

import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

/**
 * The HTML entity decoder that the Markdown parsers use resolves, in a browser, to a build that
 * needs `document`, which the preview's parse worker (src/editor/preview/worker.ts) does not have.
 * Every import of it takes the DOM-free build (a table of named references) instead, in the dev
 * server's pre-bundled dependencies and in the build alike, so the worker and the window decode
 * entities the same way. The cost is the table in the main bundle too.
 */
const entities = createRequire(import.meta.url).resolve("decode-named-character-reference");

// Tauri serves the dev build from this fixed port (see src-tauri/tauri.conf.json).
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  build: { target: "es2022", outDir: "dist" },
  resolve: { alias: [{ find: /^decode-named-character-reference$/, replacement: entities }] },
  worker: { format: "es" },
});

// The package must run in a terminal-free, DOM-free test and on the phone: no Tauri, no React, no
// DOM globals.

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const root = fileURLToPath(new URL("..", import.meta.url));
const ALLOWED_PACKAGES = new Set(["@imperium/protocol"]);
const DOM_GLOBALS =
  /\b(?:window|document|navigator|localStorage|sessionStorage|HTMLCanvasElement|CanvasRenderingContext2D|OffscreenCanvas|HTMLImageElement|ImageBitmap|requestAnimationFrame|matchMedia|devicePixelRatio|globalThis\.(?:window|document))\b/;

function sources(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? sources(join(dir, entry.name)) : /\.(ts|tsx)$/.test(entry.name) ? [join(dir, entry.name)] : [],
  );
}

const stripComments = (text: string): string => text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");

test("sources import only relative modules or the protocol types", () => {
  const files = sources(join(root, "src"));
  assert.ok(files.length > 0);
  for (const file of files) {
    const text = readFileSync(file, "utf8");
    const specifiers = [...text.matchAll(/(?:\bfrom\s*|\bimport\s*\(?\s*|\brequire\s*\(\s*)["']([^"']+)["']/g)].map(
      (match) => match[1],
    );
    for (const specifier of specifiers) {
      assert.ok(specifier?.startsWith(".") || ALLOWED_PACKAGES.has(specifier ?? ""), `${file} imports ${specifier}`);
      assert.doesNotMatch(specifier ?? "", /@tauri-apps|^react(?:-dom)?(?:\/|$)/, `${file} imports ${specifier}`);
    }
  }
});

test("sources use no DOM global", () => {
  for (const file of sources(join(root, "src"))) {
    assert.doesNotMatch(stripComments(readFileSync(file, "utf8")), DOM_GLOBALS, file);
  }
});

test("the manifest depends on no Tauri, React or app package", () => {
  const manifest = readFileSync(join(root, "package.json"), "utf8");
  assert.doesNotMatch(manifest, /@tauri-apps\/|"react"|"react-dom"|@imperium\/(?:desktop|phone|ui|client)/);
});

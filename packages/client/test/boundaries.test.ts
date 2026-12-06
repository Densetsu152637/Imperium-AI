// The package must stay usable from the phone app: no Tauri, and nothing from the apps.

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const root = fileURLToPath(new URL("..", import.meta.url));

function sources(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
    entry.isDirectory() ? sources(join(dir, entry.name)) : /\.(ts|tsx)$/.test(entry.name) ? [join(dir, entry.name)] : [],
  );
}

test("no file in the package imports @tauri-apps or reaches into apps/", () => {
  const files = sources(join(root, "src"));
  assert.ok(files.length > 0);
  for (const file of files) {
    const text = readFileSync(file, "utf8");
    assert.doesNotMatch(text, /@tauri-apps\//, file);
    assert.doesNotMatch(text, /from "[^"]*\bapps\//, file);
  }
  const manifest = readFileSync(join(root, "package.json"), "utf8");
  assert.doesNotMatch(manifest, /@tauri-apps\//);
});

test("the session logic imports nothing from the desktop's own folders", () => {
  for (const file of sources(join(root, "src", "sessions"))) {
    const text = readFileSync(file, "utf8");
    assert.doesNotMatch(text, /from "\.\.\/(?!sessions\/)/, file);
  }
});

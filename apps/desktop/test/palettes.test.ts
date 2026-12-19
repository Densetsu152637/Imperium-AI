// The palettes (src/settings/palettes.ts): what a saved settings document yields, what is painted
// before the stylesheet loads, and what the picker shows. settings.ts keeps them through
// `palettesOf` on load and on apply; it pulls in browser-only modules, so its use of these is
// checked from its source. Run with `pnpm test`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import {
  DARK_PALETTES,
  DEFAULT_PALETTES,
  LIGHT_PALETTES,
  darkPalette,
  lightPalette,
  paletteBackground,
  paletteOptions,
  palettePreview,
  palettesOf,
} from "../src/settings/palettes.ts";

const source = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

test("the defaults are navy and lilac, each first in its table, with at least three palettes a theme", () => {
  assert.deepEqual(DEFAULT_PALETTES, { darkPalette: "navy", lightPalette: "lilac" });
  assert.equal(Object.keys(DARK_PALETTES)[0], "navy");
  assert.equal(Object.keys(LIGHT_PALETTES)[0], "lilac");
  assert.ok(Object.keys(DARK_PALETTES).length >= 3 && Object.keys(LIGHT_PALETTES).length >= 3);
});

test("a saved document keeps its palettes; one from before them, or naming one unknown here, gets the default", () => {
  assert.deepEqual(palettesOf({ darkPalette: "ember", lightPalette: "mint" }), { darkPalette: "ember", lightPalette: "mint" });
  // Each theme's choice is kept apart: a document may have set only one.
  assert.deepEqual(palettesOf({ darkPalette: "teal" }), { darkPalette: "teal", lightPalette: "lilac" });
  // Version 2 documents have neither field.
  assert.deepEqual(palettesOf({}), DEFAULT_PALETTES);
  // A palette a newer version saved, another theme's palette, an inherited property name, or not a string.
  for (const odd of ["sunset", "peach", "toString", "__proto__", "", 3, null, undefined, { navy: true }]) {
    assert.equal(darkPalette(odd), "navy", String(odd));
  }
  for (const odd of ["navy", "constructor", 0, null]) assert.equal(lightPalette(odd), "lilac", String(odd));
});

test("a saved palette survives the round trip through a settings document", () => {
  // What saveSettings writes and loadSettings reads back: JSON, with fields this version does not know kept beside them.
  const saved = JSON.parse(JSON.stringify({ theme: "dark", ...palettesOf({ darkPalette: "aubergine", lightPalette: "peach" }), version: 2, later: 1 }));
  assert.deepEqual(palettesOf(saved), { darkPalette: "aubergine", lightPalette: "peach" });
});

test("the background painted before the stylesheet is the palette's own, for the theme in effect", () => {
  const palettes = { darkPalette: "ember", lightPalette: "peach" } as const;
  assert.equal(paletteBackground("dark", palettes), DARK_PALETTES.ember.bg);
  assert.equal(paletteBackground("light", palettes), LIGHT_PALETTES.peach.bg);
  assert.equal(paletteBackground("dark", DEFAULT_PALETTES), "#040813");
});

test("the picker has one option per palette in the table's order, each with a picture of its own glow", () => {
  const options = paletteOptions(LIGHT_PALETTES);
  assert.deepEqual(options.map((option) => option.value), Object.keys(LIGHT_PALETTES));
  assert.deepEqual(options.map((option) => option.label), ["Lilac", "Peach", "Mint"]);
  assert.deepEqual(paletteOptions(DARK_PALETTES).map((option) => option.label), ["Navy", "Aubergine", "Deep teal", "Ember"]);
  for (const [name, info] of Object.entries({ ...DARK_PALETTES, ...LIGHT_PALETTES })) {
    const fill = palettePreview(info);
    assert.ok(fill.startsWith("radial-gradient(") && fill.includes(info.glow) && fill.includes(info.base), name);
  }
  // No two palettes of a theme look the same in the picker.
  for (const table of [DARK_PALETTES, LIGHT_PALETTES]) assert.equal(new Set(paletteOptions(table).map((option) => option.fill)).size, Object.keys(table).length);
});

test("settings.ts defaults, loads, applies and remembers the palettes, and Settings shows a picker for each theme", () => {
  const settings = source("../src/settings/settings.ts");
  // The default document, the load (a migration default for older documents) and the apply all go through palettes.ts.
  assert.match(settings, /export const DEFAULT_SETTINGS: AppSettings = \{[^}]*\.\.\.DEFAULT_PALETTES,/);
  assert.match(settings, /return \{ \.\.\.merged, \.\.\.palettesOf\(merged\),/);
  const apply = /export function applySettings\(settings: AppSettings\): void \{([\s\S]*?)\n\}/.exec(settings)?.[1] ?? "";
  for (const line of ["const palettes = palettesOf(settings);", "root.dataset.dark = palettes.darkPalette;", "root.dataset.light = palettes.lightPalette;", "rememberPalettes(palettes);"]) {
    assert.ok(apply.includes(line), line);
  }
  const fields = source("../src/settings/fields.ts");
  for (const [key, table] of [["darkPalette", "DARK_PALETTES"], ["lightPalette", "LIGHT_PALETTES"]]) {
    const entry = fields.slice(fields.indexOf(`key: "${key}",`)).split("},")[0];
    assert.ok(entry.includes('section: "appearance",') && entry.includes(`control: { type: "swatches", options: paletteOptions(${table}) `), key);
  }
  // The first paint reads them too (main.tsx), before the settings document has loaded.
  const main = source("../src/main.tsx");
  assert.ok(main.includes("document.documentElement.dataset.dark = palettes.darkPalette;") && main.includes("document.documentElement.dataset.light = palettes.lightPalette;"));
});

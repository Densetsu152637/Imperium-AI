// The appearance rules of src/settings/appearance.ts: the transparency in effect and the one-time
// move of the old default accent. Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { migrateAccent, resolvedTransparency, SETTINGS_VERSION } from "../src/settings/appearance.ts";

const system = (...on: string[]) => (query: string) => on.includes(query);

test("glass and reduced are what was chosen; system follows the operating system", () => {
  assert.equal(resolvedTransparency("glass", system()), "glass");
  assert.equal(resolvedTransparency("reduced", system()), "reduced");
  assert.equal(resolvedTransparency("system", system()), "glass");
  assert.equal(resolvedTransparency("system", system("(prefers-reduced-transparency: reduce)")), "reduced");
  assert.equal(resolvedTransparency("system", system("(prefers-contrast: more)")), "reduced");
  // A chosen glass is kept when the system only prefers less transparency or more contrast.
  assert.equal(resolvedTransparency("glass", system("(prefers-reduced-transparency: reduce)", "(prefers-contrast: more)")), "glass");
});

test("forced colours are always reduced, whatever was chosen", () => {
  for (const chosen of ["system", "glass", "reduced"] as const) {
    assert.equal(resolvedTransparency(chosen, system("(forced-colors: active)")), "reduced");
  }
});

test("a saved cyan from before white was the default moves to white once; a chosen accent is kept", () => {
  assert.equal(migrateAccent({ accent: "cyan", version: 1 }), "white");
  assert.equal(migrateAccent({ accent: "cyan" }), "white");
  assert.equal(migrateAccent({ version: 1 }), "white");
  assert.equal(migrateAccent({ accent: "violet", version: 1 }), null);
  // After the move the document is at this version, so cyan chosen again stays.
  assert.equal(migrateAccent({ accent: "cyan", version: SETTINGS_VERSION }), null);
});

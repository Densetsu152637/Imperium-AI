// The title bar's Help menu (src/tour/helpMenuItems.ts). Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { helpEntries } from "../src/tour/helpMenuItems.ts";

test("the menu offers the tour first, then the shortcuts and About", () => {
  assert.deepEqual(
    helpEntries().map((entry) => entry.action),
    ["tour", "shortcuts", "about"],
  );
});

test("every entry has text and a tooltip, and the labels are distinct", () => {
  const entries = helpEntries();
  for (const entry of entries) assert.ok(entry.label && entry.title, entry.action);
  assert.equal(new Set(entries.map((entry) => entry.label)).size, entries.length);
});

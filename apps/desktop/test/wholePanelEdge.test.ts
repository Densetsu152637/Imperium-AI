import assert from "node:assert/strict";
import { test } from "node:test";

import { wholePanelEdge } from "../src/layout/wholePanelEdge.ts";

test("the resting panel edge moves above a partly shown row and earlier overlapping content", () => {
  assert.equal(wholePanelEdge(52, [{ top: 8, bottom: 24 }, { top: 44, bottom: 64 }, { top: 38, bottom: 46 }]), 38);
});

test("the resting panel edge preserves whole rows and content outside that edge", () => {
  assert.equal(wholePanelEdge(52, [{ top: 24, bottom: 52 }, { top: 52, bottom: 68 }]), 52);
});

import assert from "node:assert/strict";
import { test } from "node:test";

import { restingPanelEdge, wholePanelEdge } from "../src/layout/wholePanelEdge.ts";

test("the resting panel edge moves above a partly shown row and earlier overlapping content", () => {
  assert.equal(wholePanelEdge(52, [{ top: 8, bottom: 24 }, { top: 44, bottom: 64 }, { top: 38, bottom: 46 }]), 38);
});

test("the resting panel edge preserves whole rows and content outside that edge", () => {
  assert.equal(wholePanelEdge(52, [{ top: 24, bottom: 52 }, { top: 52, bottom: 68 }]), 52);
});

test("an oversized bordered wrapper can show a whole line when it leads the panel", () => {
  const firstLine = { top: 16, bottom: 32 };
  const wrappedLine = { top: 34, bottom: 55 };
  const nested = { top: 14, bottom: 69, contents: [firstLine, wrappedLine] };
  const card = { top: 4, bottom: 86, contents: [firstLine, wrappedLine] };
  assert.equal(restingPanelEdge(0, 52, [firstLine, wrappedLine], [card, nested]), 34);
});

test("a short bordered box stays whole or undisplayed when there is useful text above it", () => {
  const earlier = { top: 4, bottom: 20 };
  const inside = { top: 34, bottom: 48 };
  const card = { top: 28, bottom: 56, contents: [inside] };
  assert.equal(restingPanelEdge(0, 52, [earlier, inside], [card]), 28);
  assert.equal(restingPanelEdge(0, 60, [earlier, inside], [card]), 60);
});

test("an atomic control cannot be split by relaxing its bordered wrapper", () => {
  const label = { top: 16, bottom: 32 };
  const control = { top: 40, bottom: 64 };
  const card = { top: 4, bottom: 86, contents: [label, control] };
  assert.equal(restingPanelEdge(0, 52, [label, control], [card]), 40);
  assert.equal(restingPanelEdge(0, 52, [], [{ top: 4, bottom: 86, contents: [] }]), 4);
});

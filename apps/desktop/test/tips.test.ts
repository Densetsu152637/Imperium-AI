// The contextual first-use tips (src/tour/tips.ts). Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { dueTip, escDismisses, FIRST_USE_TIPS, recordTip, seenTips, type Tip } from "../src/tour/tips.ts";

const tips: Tip[] = [
  { id: "a", title: "A", body: "a", target: "#a" },
  { id: "b", title: "B", body: "b", target: "#b" },
];
const present = (...selectors: string[]) => (selector: string) => selectors.includes(selector);

test("the shipped tips have unique ids, text and a target", () => {
  assert.equal(new Set(FIRST_USE_TIPS.map((tip) => tip.id)).size, FIRST_USE_TIPS.length);
  for (const tip of FIRST_USE_TIPS) {
    assert.ok(tip.title && tip.body && tip.target, tip.id);
  }
});

test("a tip is due once its feature is on screen, and only then", () => {
  assert.equal(dueTip(tips, [], present(), false), null);
  assert.equal(dueTip(tips, [], present("#b"), false)?.id, "b");
  assert.equal(dueTip(tips, [], present("#a", "#b"), false)?.id, "a");
});

test("a tip already seen is never due again", () => {
  assert.equal(dueTip(tips, ["a"], present("#a"), false), null);
  assert.equal(dueTip(tips, ["a"], present("#a", "#b"), false)?.id, "b");
});

test("nothing is due while a dialog or the tour needs the user", () => {
  assert.equal(dueTip(tips, [], present("#a"), true), null);
});

test("recording a tip remembers it once, keeping other settings", () => {
  const first = recordTip({ tipsSeen: [], other: 1 }, "a");
  assert.deepEqual(first, { tipsSeen: ["a"], other: 1 });
  assert.equal(recordTip(first, "a"), first);
  assert.deepEqual(recordTip(first, "b").tipsSeen, ["a", "b"]);
});

test("a settings document without a usable record reads as nothing seen", () => {
  assert.deepEqual(seenTips({}), []);
  assert.deepEqual(seenTips({ tipsSeen: "a" as never }), []);
  assert.deepEqual(seenTips({ tipsSeen: ["a", 3 as never, "b"] }), ["a", "b"]);
  assert.deepEqual(recordTip({} as { tipsSeen: string[] }, "a").tipsSeen, ["a"]);
});

test("Esc dismisses only when unused and focus is in the tip or nowhere in particular", () => {
  const esc = { key: "Escape", defaultPrevented: false };
  assert.equal(escDismisses(esc, { inTip: true, onBody: false }), true);
  assert.equal(escDismisses(esc, { inTip: false, onBody: true }), true);
  assert.equal(escDismisses(esc, { inTip: false, onBody: false }), false);
  assert.equal(escDismisses({ ...esc, defaultPrevented: true }, { inTip: true, onBody: false }), false);
  assert.equal(escDismisses({ key: "Enter", defaultPrevented: false }, { inTip: true, onBody: false }), false);
});

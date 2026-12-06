// Switching sessions by key (src/sessions/cycle.ts). Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { adjacentSession } from "../src/sessions/cycle.ts";

test("the next and previous session wrap around the list", () => {
  const ids = ["a", "b", "c"];
  assert.equal(adjacentSession(ids, "a", 1), "b");
  assert.equal(adjacentSession(ids, "c", 1), "a");
  assert.equal(adjacentSession(ids, "a", -1), "c");
  assert.equal(adjacentSession(ids, "b", -1), "a");
});

test("with no open session the first or last is chosen", () => {
  assert.equal(adjacentSession(["a", "b"], null, 1), "a");
  assert.equal(adjacentSession(["a", "b"], null, -1), "b");
  // The open session is archived (not in the list): the same.
  assert.equal(adjacentSession(["a", "b"], "gone", 1), "a");
  assert.equal(adjacentSession(["a", "b"], "gone", -1), "b");
});

test("nothing to switch to gives null", () => {
  assert.equal(adjacentSession([], null, 1), null);
  assert.equal(adjacentSession([], "a", -1), null);
  assert.equal(adjacentSession(["a"], "a", 1), null);
});

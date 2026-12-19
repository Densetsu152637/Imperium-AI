// Which rows joined a list after it was first shown (src/shared/joined.ts). Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { afterShowing } from "../src/shared/joined.ts";

const joined = (record: ReturnType<typeof afterShowing>) => [...(record?.joined ?? [])];

test("the rows a list starts with are not arrivals, however many", () => {
  const first = afterShowing(null, ["a", "b", "c"]);
  assert.deepEqual(joined(first), []);
  // The same rows again (a re-render, a reorder) change nothing, and give back the same record.
  assert.equal(afterShowing(first, ["c", "a", "b"]), first);
});

test("an empty list is still waiting: the rows that then load are its start", () => {
  const waiting = afterShowing(null, []);
  assert.equal(waiting, null);
  assert.deepEqual(joined(afterShowing(waiting, ["a", "b"])), []);
});

test("a row first seen later joined, and stays joined; one that leaves and returns does not join twice", () => {
  const start = afterShowing(null, ["a"]);
  const grown = afterShowing(start, ["b", "a"]);
  assert.deepEqual(joined(grown), ["b"]);
  const shrunk = afterShowing(grown, ["b"]);
  assert.deepEqual(joined(shrunk), ["b"]);
  assert.deepEqual(joined(afterShowing(shrunk, ["a", "b", "c"])), ["b", "c"]);
});

test("a list that mounts again starts over: nothing has joined", () => {
  assert.deepEqual(joined(afterShowing(null, ["a", "b", "c"])), []);
});

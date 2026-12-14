import assert from "node:assert/strict";
import test from "node:test";
import { clockOffset, frameAt, frameForState, reducedMotion } from "../src/index.ts";

// Same inputs and expected frames as `frame_at` in crates/imperium-pets/tests/term.rs.
const D = [100, 200, 100];

test("a loop starts on frame 0 and advances at each boundary", () => {
  assert.deepEqual(frameAt(D, true, 1000, 1000), { index: 0, finished: false });
  assert.deepEqual(frameAt(D, true, 1000, 1099), { index: 0, finished: false });
  assert.deepEqual(frameAt(D, true, 1000, 1100), { index: 1, finished: false });
  assert.deepEqual(frameAt(D, true, 1000, 1299), { index: 1, finished: false });
  assert.deepEqual(frameAt(D, true, 1000, 1300), { index: 2, finished: false });
});

test("a loop wraps and never finishes", () => {
  assert.deepEqual(frameAt(D, true, 0, 400), { index: 0, finished: false });
  assert.deepEqual(frameAt(D, true, 0, 550), { index: 1, finished: false });
  assert.deepEqual(frameAt(D, true, 0, 4_000_000_050), { index: 0, finished: false });
});

test("a one-shot holds its last frame and finishes at the total", () => {
  assert.deepEqual(frameAt(D, false, 0, 399), { index: 2, finished: false });
  assert.deepEqual(frameAt(D, false, 0, 400), { index: 2, finished: true });
  assert.deepEqual(frameAt(D, false, 0, 90_000), { index: 2, finished: true });
});

test("a now before since shows the first frame", () => {
  assert.deepEqual(frameAt(D, true, 5000, 4000), { index: 0, finished: false });
  assert.deepEqual(frameAt(D, false, 5000, 0), { index: 0, finished: false });
});

test("degenerate durations are frame 0", () => {
  assert.deepEqual(frameAt([], true, 0, 500), { index: 0, finished: false });
  assert.deepEqual(frameAt([0, 0], false, 0, 500), { index: 0, finished: true });
  assert.deepEqual(frameAt([0, 100], true, 0, 50), { index: 1, finished: false });
});

test("fractional elapsed time is floored", () => {
  assert.deepEqual(frameAt(D, true, 0, 99.9), { index: 0, finished: false });
});

const state = { durations: D, looping: true, since_unix_ms: 10_000, now_unix_ms: 10_150 };

test("clockOffset is the daemon's clock minus the client's, and absent for an older daemon", () => {
  assert.equal(clockOffset(state, 3_000), 7_150);
  assert.equal(clockOffset({}, 3_000), undefined);
});

test("a client clock minutes off still draws the daemon's frame", () => {
  // The daemon says it is 150 ms into the animation; the client's clock is 5 minutes slow.
  const received = 10_150 - 300_000;
  assert.equal(frameForState(state, received, received).index, 1);
  assert.equal(frameForState(state, received, received + 150).index, 2);
  // And 5 minutes fast.
  const fast = 10_150 + 300_000;
  assert.equal(frameForState(state, fast, fast).index, 1);
  // Unskewed gives the same answer.
  assert.equal(frameForState(state, 10_150, 10_150).index, 1);
});

test("without now_unix_ms the animation starts at receipt", () => {
  const old = { durations: D, looping: false, since_unix_ms: 1 };
  assert.deepEqual(frameForState(old, 50_000, 50_000), { index: 0, finished: false });
  assert.deepEqual(frameForState(old, 50_000, 50_250), { index: 1, finished: false });
  assert.deepEqual(frameForState(old, 50_000, 50_400), { index: 2, finished: true });
});

test("reduced motion shows the first frame only", () => {
  assert.equal(reducedMotion(true, 2), 0);
  assert.equal(reducedMotion(false, 2), 2);
});

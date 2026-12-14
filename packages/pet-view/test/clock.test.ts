import assert from "node:assert/strict";
import test from "node:test";
import { clockOffset, frameAt, frameForState, reducedMotion } from "../src/index.ts";

// Ported verbatim from the frame clock tests in crates/imperium-pets/tests/term.rs (inputs and
// expected outputs). Keep the two tables identical.
const IDLE = [280, 110, 110, 140, 140, 320];
const WAVE = [140, 140, 140, 280];
const at = (index: number, finished: boolean) => ({ index, finished });

test("a looping animation wraps", () => {
  assert.equal(IDLE.reduce((a, b) => a + b, 0), 1100);
  assert.deepEqual(frameAt(IDLE, true, 1000, 1000), at(0, false));
  assert.deepEqual(frameAt(IDLE, true, 1000, 1279), at(0, false));
  assert.deepEqual(frameAt(IDLE, true, 1000, 1280), at(1, false));
  assert.deepEqual(frameAt(IDLE, true, 1000, 1000 + 1099), at(5, false));
  assert.deepEqual(frameAt(IDLE, true, 1000, 1000 + 1100), at(0, false));
  assert.deepEqual(frameAt(IDLE, true, 1000, 1000 + 1100 * 40 + 300), at(1, false));
});

test("a one-shot finishes and holds its last frame", () => {
  assert.deepEqual(frameAt(WAVE, false, 0, 699), at(3, false));
  assert.deepEqual(frameAt(WAVE, false, 0, 700), at(3, true));
  assert.deepEqual(frameAt(WAVE, false, 0, 90_000), at(3, true));
});

test("a start in the future shows the first frame and empty timings are finished", () => {
  assert.deepEqual(frameAt(IDLE, true, 5000, 100), at(0, false));
  assert.deepEqual(frameAt([], true, 0, 100), at(0, true));
  assert.deepEqual(frameAt([0, 0], false, 0, 100), at(0, true));
  assert.deepEqual(frameAt([0, 0], true, 0, 100), at(0, true));
});

test("a skewed client clock shows the daemon's frame", () => {
  // The daemon started the animation at 10_000 and sent the message at 10_450 on its clock. The
  // phone's clock is 11 minutes and 300 ms fast, so it receives the message at 10_450 + 660_300.
  const [since, daemonNow, skew] = [10_000, 10_450, 660_300];
  const receive = daemonNow + skew;
  const state = { durations: IDLE, looping: true, since_unix_ms: since, now_unix_ms: daemonNow };
  assert.equal(clockOffset(state, receive), -skew);
  // 300 ms later on the phone, 750 ms into the animation on the daemon.
  const want = frameAt(IDLE, true, since, daemonNow + 300);
  assert.deepEqual(want, at(4, false));
  assert.deepEqual(frameForState(state, receive, receive + 300), want);
  // Without the offset the phone is 660 s ahead (not a multiple of the 1100 ms loop) and lands
  // elsewhere: this is the negative control.
  assert.notEqual(660_300 % 1100, 0);
  assert.notDeepEqual(frameAt(IDLE, true, since, receive + 300), want);
  assert.notDeepEqual(frameForState({ ...state, now_unix_ms: undefined }, receive, receive + 300), want);
  // A slow clock works the same way.
  const slow = daemonNow - 5000;
  assert.equal(clockOffset(state, slow), 5000);
  assert.deepEqual(frameForState(state, slow, slow + 300), want);
  assert.notDeepEqual(frameAt(IDLE, true, since, slow + 300), want);
  // The offset cannot push the time below zero.
  const early = { durations: IDLE, looping: true, since_unix_ms: 0, now_unix_ms: 4000 };
  assert.equal(clockOffset(early, 5000), -1000);
  assert.deepEqual(frameForState(early, 5000, 10), at(0, false));
});

test("clockOffset is absent for an older daemon, whether the field is missing or null", () => {
  assert.equal(clockOffset({}, 3_000), undefined);
  assert.equal(clockOffset({ now_unix_ms: null }, 3_000), undefined);
  assert.equal(clockOffset({ now_unix_ms: 10_150 }, 3_000), 7_150);
});

test("without now_unix_ms the animation starts at receipt", () => {
  const old = { durations: WAVE, looping: false, since_unix_ms: 1 };
  assert.deepEqual(frameForState(old, 50_000, 50_000), at(0, false));
  assert.deepEqual(frameForState(old, 50_000, 50_150), at(1, false));
  assert.deepEqual(frameForState(old, 50_000, 50_700), at(3, true));
});

test("reduced motion shows the first frame only", () => {
  assert.equal(reducedMotion(true, 2), 0);
  assert.equal(reducedMotion(false, 2), 2);
});

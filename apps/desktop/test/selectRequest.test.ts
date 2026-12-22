// The `sessions.select` request (src/mods/selectRequest.ts): only listed sessions are shown, and
// the permission table gates it. Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { SELECT_INTERVAL_MS, acceptsSelect, recordGesture, resetSelectThrottle, selectSession, GESTURE_MS } from "../src/mods/selectRequest.ts";

const listed = (id: string) => ({ sessionId: id }) as never;

resetSelectThrottle();
test("a listed session is shown and the request answers true", () => {
  const shown: string[] = [];
  const host = { sessions: [listed("a"), listed("b")], select: (id: string) => void shown.push(id) };
  recordGesture("m", 1000);
  assert.equal(selectSession(host, { sessionId: "b" }, "m", true, 1000), true);
  assert.deepEqual(shown, ["b"]);
});

test("an unknown, missing or mistyped session id changes nothing and does not throw", () => {
  const shown: string[] = [];
  const host = { sessions: [listed("a")], select: (id: string) => void shown.push(id) };
  for (const params of [{ sessionId: "gone" }, {}, { sessionId: 7 }, { sessionId: null }, { session: "a" }]) {
    recordGesture("m", 1000);
    assert.equal(selectSession(host, params, "m", true, 1000), false, JSON.stringify(params));
  }
  assert.deepEqual(shown, []);
});

test("sessions.select needs its own permission, not sessions:read", () => {
  const text = readFileSync(fileURLToPath(new URL("../src/mods/ModFrame.tsx", import.meta.url)), "utf8");
  assert.match(text, /"sessions\.select":\s*"sessions:select"/);
  assert.match(text, /"sessions\.selected":\s*"sessions:read"/);
});

test("a mod may switch once per interval, each mod on its own clock", () => {
  resetSelectThrottle();
  const shown: string[] = [];
  const host = { sessions: [listed("a")], select: (id: string) => void shown.push(id) };
  const ask = (mod: string, at: number) => {
    recordGesture(mod, at);
    return selectSession(host, { sessionId: "a" }, mod, true, at);
  };
  assert.equal(ask("m", 5000), true);
  assert.equal(ask("m", 5000 + SELECT_INTERVAL_MS - 1), false);
  assert.equal(ask("other", 5001), true);
  assert.equal(ask("m", 5000 + SELECT_INTERVAL_MS), true);
  assert.equal(shown.length, 3);
});

test("the main window acts, and comes forward, only for a session it lists", () => {
  const known = { a: {} };
  assert.equal(acceptsSelect(known, "a"), true);
  assert.equal(acceptsSelect(known, "gone"), false);
  assert.equal(acceptsSelect(known, 3), false);
  assert.equal(acceptsSelect(known, "toString"), false);
});

test("the install prompt describes sessions:select", () => {
  const text = readFileSync(fileURLToPath(new URL("../src/settings/modInstall.ts", import.meta.url)), "utf8");
  assert.match(text, /"sessions:select":.*bring its window forward/);
});

test("without the user's press inside the mod nothing is switched", () => {
  resetSelectThrottle();
  const shown: string[] = [];
  const host = { sessions: [listed("a")], select: (id: string) => void shown.push(id) };
  const ask = (at: number, acting = true) => selectSession(host, { sessionId: "a" }, "m", acting, at);
  assert.equal(ask(1000), false, "no press");
  recordGesture("other", 1000);
  assert.equal(ask(1000), false, "a press in another mod");
  recordGesture("m", 1000);
  assert.equal(ask(1000, false), false, "the user is not at this mod");
  assert.equal(ask(1001 + GESTURE_MS), false, "an old press");
  assert.deepEqual(shown, []);
});

test("one press allows one switch, however long the mod waits", () => {
  resetSelectThrottle();
  const shown: string[] = [];
  const host = { sessions: [listed("a")], select: (id: string) => void shown.push(id) };
  recordGesture("m", 1000);
  assert.equal(selectSession(host, { sessionId: "a" }, "m", true, 1000), true);
  assert.equal(selectSession(host, { sessionId: "a" }, "m", true, 1000 + SELECT_INTERVAL_MS), false);
  assert.equal(shown.length, 1);
});

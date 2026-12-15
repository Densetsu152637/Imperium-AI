// The `sessions.select` request (src/mods/selectRequest.ts): only listed sessions are shown, and
// the permission table gates it. Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { selectSession } from "../src/mods/selectRequest.ts";

const listed = (id: string) => ({ sessionId: id }) as never;

test("a listed session is shown and the request answers true", () => {
  const shown: string[] = [];
  const host = { sessions: [listed("a"), listed("b")], select: (id: string) => void shown.push(id) };
  assert.equal(selectSession(host, { sessionId: "b" }), true);
  assert.deepEqual(shown, ["b"]);
});

test("an unknown, missing or mistyped session id changes nothing and does not throw", () => {
  const shown: string[] = [];
  const host = { sessions: [listed("a")], select: (id: string) => void shown.push(id) };
  for (const params of [{ sessionId: "gone" }, {}, { sessionId: 7 }, { sessionId: null }, { session: "a" }]) {
    assert.equal(selectSession(host, params), false, JSON.stringify(params));
  }
  assert.deepEqual(shown, []);
});

test("sessions.select needs its own permission, not sessions:read", () => {
  const text = readFileSync(fileURLToPath(new URL("../src/mods/ModFrame.tsx", import.meta.url)), "utf8");
  assert.match(text, /"sessions\.select":\s*"sessions:select"/);
  assert.match(text, /"sessions\.selected":\s*"sessions:read"/);
});

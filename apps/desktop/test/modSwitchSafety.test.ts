// What a mod's session switch must not do (src/mods/requestBridge.ts, switchGuard.ts and
// src/sessions/keptDrafts.ts).

import assert from "node:assert/strict";
import { test } from "node:test";

import { createFrameHandshake } from "../src/mods/frameHandshake.ts";
import { GESTURE_PORT, requestBridge } from "../src/mods/requestBridge.ts";
import { isUserGesture } from "../src/mods/selectRequest.ts";
import { SWITCH_GUARD_MS, markModSwitch, modJustSwitched } from "../src/mods/switchGuard.ts";
import { createKeptStore } from "../src/sessions/keptDrafts.ts";

test("only the user's own primary release, Enter or Space counts as a press", () => {
  assert.equal(isUserGesture({ isTrusted: true, type: "pointerup", button: 0 }), true);
  assert.equal(isUserGesture({ isTrusted: true, type: "keydown", key: "Enter" }), true);
  assert.equal(isUserGesture({ isTrusted: true, type: "keydown", key: " " }), true);
  assert.equal(isUserGesture({ isTrusted: false, type: "pointerup", button: 0 }), false);
  assert.equal(isUserGesture({ isTrusted: true, type: "pointerup", button: 2 }), false);
  assert.equal(isUserGesture({ isTrusted: true, type: "keydown", key: "Enter", repeat: true }), false);
  assert.equal(isUserGesture({ isTrusted: true, type: "keydown", key: "Tab" }), false);
});

test("a frame's presses and select requests use its private port, in order", () => {
  const onPort: unknown[] = [];
  const onWindow: { kind: string; token?: string; method?: string }[] = [];
  const listeners = new Map<string, (event: unknown) => void>();
  const window = {
    parent: { postMessage: (message: { kind: string }) => void onWindow.push(message) },
    addEventListener: (type: string, listener: (event: unknown) => void) => void listeners.set(type, listener),
  };
  class Channel {
    port1 = { postMessage: (message: unknown) => void onPort.push(message) };
    port2 = {};
  }
  const run = new Function("window", "MessageChannel", "waiting", `${requestBridge("secret")}; return request;`);
  const request = run(window, Channel, new Map()) as (method: string, params?: unknown) => Promise<unknown>;

  assert.deepEqual(onWindow.map((sent) => [sent.kind, sent.token]), [[GESTURE_PORT, "secret"]]);
  listeners.get("pointerup")?.({ isTrusted: false, type: "pointerup", button: 0 });
  listeners.get("keydown")?.({ isTrusted: true, type: "keydown", key: "Enter" });
  void request("sessions.select", { sessionId: "a" });
  void request("sessions.list");
  assert.deepEqual(onPort, [{ kind: "gesture" }, { kind: "request", id: 1, method: "sessions.select", params: { sessionId: "a" } }]);
  assert.equal(onWindow[1]?.method, "sessions.list");
});

test("permission buttons are held back just after a mod's switch, and only then", () => {
  const saved = new Map<string, string>();
  const storage = { getItem: (key: string) => saved.get(key) ?? null, setItem: (key: string, value: string) => void saved.set(key, value) };
  assert.equal(modJustSwitched(1000, storage), false);
  markModSwitch(1000, storage);
  assert.equal(modJustSwitched(1000, storage), true);
  assert.equal(modJustSwitched(999 + SWITCH_GUARD_MS, storage), true);
  assert.equal(modJustSwitched(1000 + SWITCH_GUARD_MS, storage), false);
});

test("an unsent message and its attachments stay with their session", () => {
  const store = createKeptStore();
  const none: string[] = [];
  store.write("a", "half-written", "");
  store.write("a:chips", (chips) => [...chips, "notes.txt"], none);
  assert.equal(store.read("b", ""), "");
  assert.deepEqual(store.read("b:chips", none), []);
  assert.equal(store.read("a", ""), "half-written");
  assert.deepEqual(store.read("a:chips", none), ["notes.txt"]);
});

test("a frame gets its document and has its port accepted only once", () => {
  const handshake = createFrameHandshake();
  const frame = {};
  let closed = 0;
  const port = { close: () => void closed++ };
  assert.equal(handshake.takeDocument(frame, "t1"), true);
  assert.equal(handshake.takeDocument(frame, "t1"), false);
  assert.equal(handshake.takePort(frame, "t1", "wrong", port), false);
  assert.equal(handshake.takePort(frame, "t1", "t1", port), true);
  assert.equal(handshake.takePort(frame, "t1", "t1", port), false);
  assert.equal(closed, 2);
  // A new document, or the iframe's new window after the app moved it, starts over.
  for (const [target, token] of [[frame, "t2"], [{}, "t2"]] as const) {
    assert.equal(handshake.takeDocument(target, token), true);
    assert.equal(handshake.takePort(target, token, token, port), true);
  }
});

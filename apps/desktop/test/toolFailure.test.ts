// A failed tool call is marked in its row and counted for the session. The components are rendered
// to markup; the load hook compiles their JSX (packages/ui/test/tsx-hooks.mjs).

import assert from "node:assert/strict";
import { register } from "node:module";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import type { Entry, SessionState, ToolEntry } from "@imperium/client";

register("../../../packages/ui/test/tsx-hooks.mjs", import.meta.url);
// Imported after the hook is registered: a static import would load before it.
const { ToolCall, ToolGroup } = await import("@imperium/ui");
const { ToolFailureCounter } = await import("../src/panels/ToolFailureCounter.tsx");

const call = (over: Partial<ToolEntry> = {}): ToolEntry => ({
  kind: "tool",
  callId: "c1",
  tool: "read_file",
  summary: "missing.rs",
  arguments: "",
  ok: false,
  output: "no such file",
  durationMs: 4,
  ...over,
});

const chip = /class="tool-failure"[^>]*>Failed</;

test("a failed call shows a failure chip in its row, with or without anything to open", () => {
  assert.match(renderToStaticMarkup(createElement(ToolCall, { entry: call() })), chip);
  assert.match(renderToStaticMarkup(createElement(ToolCall, { entry: call({ output: "" }) })), chip);
});

test("a call that succeeded or still runs shows no chip", () => {
  for (const ok of [true, null]) {
    assert.doesNotMatch(renderToStaticMarkup(createElement(ToolCall, { entry: call({ ok }) })), /tool-failure/);
  }
});

test("a folded group of calls says how many failed", () => {
  const calls = [call(), call({ callId: "c2", ok: true }), call({ callId: "c3" })];
  assert.match(renderToStaticMarkup(createElement(ToolGroup, { calls })), /class="tool-failure">2(<!-- -->)? failed</);
});

// The counter reads only each task's transcript.
const counter = (entries: Entry[], subagent: Entry[] = []) => {
  const tasks = { "task-1": { entries: subagent } } as unknown as SessionState["tasks"];
  // React separates adjacent text parts with comments in markup.
  return renderToStaticMarkup(createElement(ToolFailureCounter, { session: { entries, tasks } })).replaceAll("<!-- -->", "");
};

test("the session counts its failed calls, subagents' included", () => {
  assert.match(counter([call()]), />1 failed tool call</);
  assert.match(counter([call(), call({ callId: "c2", ok: true })], [call({ callId: "c3" })]), />2 failed tool calls</);
});

test("a session with no failed call shows no counter", () => {
  assert.equal(counter([call({ ok: true }), call({ callId: "c2", ok: null })]), "");
});

// The program card's view of a `run_script` call (src/sessions/programCard.ts), fed by the same
// events that update a live session and replay a journal. Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { ToolEntry } from "@imperium/client";

import { describeProgramCalls, programCardView, toggledOpen } from "../src/sessions/programCard.ts";

const entry = (over: Partial<ToolEntry>): ToolEntry => ({
  kind: "tool",
  callId: "c1",
  tool: "read_file",
  summary: "",
  arguments: "",
  ok: true,
  output: "",
  durationMs: null,
  ...over,
});

const program = (over: Partial<ToolEntry>) => entry({ tool: "run_script", arguments: JSON.stringify({ code: "print(len(files))" }), ...over });

test("a running program is open and counts its calls as they start", () => {
  const view = programCardView(program({ ok: null }), []);
  assert.equal(view.openWhileRunning, true);
  assert.equal(view.heading, "running");
  assert.equal(view.code, "print(len(files))");
  const calls = [entry({ callId: "c1:1" }), entry({ callId: "c1:2", ok: null })];
  assert.equal(programCardView(program({ ok: null }), calls).heading, "2 tool calls so far");
  assert.equal(describeProgramCalls(calls.slice(0, 1), true), "1 tool call so far");
});

test("a finished program is closed, with its output apart from the summary line", () => {
  const calls = [entry({ callId: "c1:1" }), entry({ callId: "c1:2", ok: false })];
  const view = programCardView(
    program({ output: "12\n(2 tool calls: read_file ×1, grep ×1; 1 failed: grep, #2)", durationMs: 2400 }),
    calls,
  );
  assert.equal(view.openWhileRunning, false);
  assert.equal(view.printed, "12");
  assert.equal(view.summary, "(2 tool calls: read_file ×1, grep ×1; 1 failed: grep, #2)");
  assert.equal(view.heading, "1 of 2 tool calls failed, 2.4 s");
});

test("a program with no calls says so", () => {
  const view = programCardView(program({ output: "(no tool calls)" }), []);
  assert.equal(view.heading, "no tool calls");
  assert.equal(view.printed, "");
});

test("only a click records a choice; a card nobody clicked closes when its program ends", () => {
  const running = programCardView(program({ ok: null }), []);
  const ended = programCardView(program({ output: "1" }), []);
  // Nothing chosen: open while it runs, closed after.
  assert.equal(null ?? running.openWhileRunning, true);
  assert.equal(null ?? ended.openWhileRunning, false);
  // A click on a running card closes it, and it stays closed; a click on a finished one opens it.
  assert.equal(toggledOpen(null, running.openWhileRunning), false);
  assert.equal(toggledOpen(null, ended.openWhileRunning), true);
  assert.equal(toggledOpen(true, false), false);
});

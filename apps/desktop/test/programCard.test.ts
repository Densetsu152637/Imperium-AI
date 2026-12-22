// The program card's view of a `run_script` call (src/sessions/programCard.ts), fed by the same
// events that update a live session and replay a journal. Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { type SessionState, type ToolEntry, applyEvent, groupToolRuns, newSession } from "@imperium/client";
import type { AgentEvent, SessionSummary } from "@imperium/protocol";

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

test("the card updates live as the session's events arrive", () => {
  const summary = { session_id: "s1", project_dir: "/work", model: "fake:m", title: "One", status: "idle" } as unknown as SessionSummary;
  const apply = (state: SessionState, body: Record<string, unknown>) =>
    applyEvent(state, { agent_id: "root", event: body } as unknown as AgentEvent, 0);
  const view = (state: SessionState) => {
    const [item] = groupToolRuns(state.entries);
    assert.ok(item.kind === "program");
    return programCardView(item.program, item.calls);
  };
  const started = (call_id: string, tool: string, more: Record<string, unknown> = {}) => ({ type: "tool_started", call_id, tool, summary: tool, arguments: "{}", ...more });
  const finished = (call_id: string, tool: string, ok: boolean, output: string) => ({ type: "tool_finished", call_id, tool, ok, output, duration_ms: 5 });

  let state = apply(newSession(summary), started("c1", "run_script", { arguments: JSON.stringify({ code: "print(1)" }) }));
  assert.equal(view(state).heading, "running");
  state = apply(state, started("c1:1", "read_file", { parent_call_id: "c1" }));
  assert.equal(view(state).heading, "1 tool call so far");
  state = apply(state, finished("c1:1", "read_file", true, "text"));
  // A call refused before it started has no `tool_started`, so no parent: its id places it.
  state = apply(state, finished("c1:2", "write_file", false, "write_file was refused"));
  assert.equal(view(state).heading, "2 tool calls so far");
  state = apply(state, finished("c1", "run_script", true, "1\n(2 tool calls: read_file ×1, write_file ×1; 1 failed: write_file, #2)"));
  assert.equal(view(state).heading, "1 of 2 tool calls failed, 5 ms");
  assert.equal(view(state).openWhileRunning, false);
  assert.equal(groupToolRuns(state.entries).length, 1);
});

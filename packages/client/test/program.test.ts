// A `run_script` program in the transcript: the calls it makes nest under it as events arrive and
// when a journal is replayed, and a withdrawn approval ends with its reason (src/sessions/sessions.ts,
// toolCalls.ts). Run with `pnpm -F @imperium/client test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { AgentEvent, SessionSummary } from "@imperium/protocol";

import { applyEvent, newSession, type SessionState } from "../src/sessions/sessions.ts";
import { groupToolRuns, itemForEntry, programCode, splitProgramOutput } from "../src/sessions/toolCalls.ts";

const summary = { session_id: "s1", project_dir: "/work", environment_id: "e", folders: ["/work"], model: "fake:m", title: "One", status: "idle" } as unknown as SessionSummary;

const event = (body: Record<string, unknown>, agent = "root"): AgentEvent => ({ agent_id: agent, event: body }) as unknown as AgentEvent;
const started = (call_id: string, tool: string, parent_call_id?: string) =>
  event({ type: "tool_started", call_id, tool, summary: `${tool} ${call_id}`, arguments: tool === "run_script" ? JSON.stringify({ code: "print(1)" }) : "{}", ...(parent_call_id ? { parent_call_id } : {}) });
const finished = (call_id: string, tool: string, output = "ok") => event({ type: "tool_finished", call_id, tool, ok: true, output, duration_ms: 5 });

const replay = (events: AgentEvent[]): SessionState => events.reduce((state, next) => applyEvent(state, next, 0), newSession(summary));

const PROGRAM_RUN = [
  started("c1", "run_script"),
  started("c1:1", "read_file", "c1"),
  finished("c1:1", "read_file"),
  started("c1:2", "grep", "c1"),
];

test("a program's calls nest under it while it runs, and the card is its own item", () => {
  const live = replay(PROGRAM_RUN);
  const [item] = groupToolRuns(live.entries);
  assert.equal(item.kind, "program");
  assert.ok(item.kind === "program");
  assert.deepEqual(item.calls.map((call) => [call.callId, call.ok]), [["c1:1", true], ["c1:2", null]]);
  assert.equal(item.program.ok, null);
  assert.equal(groupToolRuns(live.entries).length, 1);
});

test("a replayed journal rebuilds the same nested card as the live events", () => {
  const events = [...PROGRAM_RUN, finished("c1:2", "grep"), finished("c1", "run_script", "1\n(2 tool calls: read_file ×1, grep ×1)")];
  const live = replay(events);
  const again = replay(events);
  assert.deepEqual(groupToolRuns(again.entries), groupToolRuns(live.entries));
  const [item] = groupToolRuns(live.entries);
  assert.ok(item.kind === "program");
  assert.equal(item.program.ok, true);
  assert.equal(item.calls.length, 2);
});

test("calls before and after a program stay in their own groups, and an orphaned call stays visible", () => {
  const live = replay([
    started("a", "read_file"),
    finished("a", "read_file"),
    started("b", "grep"),
    finished("b", "grep"),
    ...PROGRAM_RUN,
    started("z:1", "read_file", "z"),
    finished("z:1", "read_file"),
  ]);
  assert.deepEqual(groupToolRuns(live.entries).map((item) => item.kind), ["tools", "program", "entry"]);
});

test("a search hit on a nested call lands on the program's item", () => {
  const live = replay([...PROGRAM_RUN, event({ type: "text_delta", text: "done" })]);
  const items = groupToolRuns(live.entries);
  assert.equal(itemForEntry(items, 2), 0);
  assert.equal(itemForEntry(items, 3), 1);
});

test("a withdrawn approval is over, and says why", () => {
  const asked = replay([event({ type: "permission_requested", request_id: 7, tool: "run_command", summary: "run ls" })]);
  assert.equal(asked.entries[0].kind === "permission" && asked.entries[0].answered, false);
  const withdrawn = applyEvent(asked, event({ type: "permission_withdrawn", request_id: 7, reason: "the program waited too long" }), 0);
  const [entry] = withdrawn.entries;
  assert.ok(entry.kind === "permission");
  assert.equal(entry.answered, true);
  assert.equal(entry.decision, "withdrawn");
  assert.equal(entry.withdrawnReason, "the program waited too long");
  // Another request is left alone.
  const other = applyEvent(asked, event({ type: "permission_withdrawn", request_id: 8, reason: "x" }), 0);
  assert.ok(other.entries[0].kind === "permission" && !other.entries[0].answered && other.entries[0].decision === undefined);
});

test("the program's code and its closing summary come out of the call", () => {
  assert.equal(programCode(JSON.stringify({ code: "print(1)\nprint(2)" })), "print(1)\nprint(2)");
  assert.equal(programCode('{"code": "print(1'), '{"code": "print(1');
  assert.equal(programCode(""), "");
  assert.deepEqual(splitProgramOutput("42\n(3 tool calls: read_file ×3)"), { printed: "42", summary: "(3 tool calls: read_file ×3)" });
  assert.deepEqual(splitProgramOutput("(no tool calls)"), { printed: "", summary: "(no tool calls)" });
  assert.deepEqual(splitProgramOutput("just text"), { printed: "just text", summary: "" });
  assert.deepEqual(splitProgramOutput("Traceback\n(2 tool calls: grep ×2; 1 failed: grep, #1)"), {
    printed: "Traceback",
    summary: "(2 tool calls: grep ×2; 1 failed: grep, #1)",
  });
});

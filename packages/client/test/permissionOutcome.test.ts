// What an answered permission request says it became (src/sessions/sessions.ts): the user's
// decision, allowed once its tool started, or withdrawn by the agent. Run with
// `pnpm -F @imperium/client test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { AgentEvent, SessionSummary } from "@imperium/protocol";

import { applyEvent, describeOutcome, markAnswered, newSession, type SessionState } from "../src/sessions/sessions.ts";

const summary = { session_id: "s1", project_dir: "/work", folders: ["/work"], model: "fake:m", title: "One", status: "idle" } as unknown as SessionSummary;

const event = (body: Record<string, unknown>): AgentEvent => ({ agent_id: "root", event: body }) as unknown as AgentEvent;

const asked = (requestId: number): SessionState =>
  applyEvent(newSession(summary), event({ type: "permission_requested", request_id: requestId, tool: "run_command", summary: "cargo test" }));

const outcome = (state: SessionState): string => {
  const entry = state.entries.find((one) => one.kind === "permission");
  assert.ok(entry && entry.kind === "permission");
  return entry.answered ? describeOutcome(entry) : "pending";
};

test("the user's decision in this window is what an answered request shows", () => {
  assert.equal(outcome(asked(1)), "pending");
  assert.equal(outcome(markAnswered(asked(1), 1, "allow")), "Allowed");
  assert.equal(outcome(markAnswered(asked(1), 1, "allow_for_session")), "Allowed for this session");
  assert.equal(outcome(markAnswered(asked(1), 1, "deny")), "Denied");
  assert.equal(outcome(markAnswered(asked(1), 1, "allow_and_switch_mode")), "Allowed, and switched to auto mode");
  assert.equal(outcome(markAnswered(asked(1), 1, { allow_always: { rules: [] } })), "Always allowed");
  assert.equal(outcome(markAnswered(asked(1), 1, { deny: { comment: "use pnpm" } })), "Denied with a comment");
  // Answered with no decision known (an older caller) still reads as answered.
  assert.equal(outcome(markAnswered(asked(1), 1)), "Answered");
});

test("a request answered elsewhere shows Allowed once its tool starts, and keeps a decision made here", () => {
  const started = event({ type: "tool_started", call_id: "c1", tool: "run_command", summary: "cargo test" });
  assert.equal(outcome(applyEvent(asked(1), started)), "Allowed");
  assert.equal(outcome(applyEvent(markAnswered(asked(1), 1, "allow_for_session"), started)), "Allowed for this session");
  // A tool that finished without starting, for another reason, does not say how it was answered.
  assert.equal(outcome(applyEvent(asked(1), event({ type: "tool_finished", call_id: "c1", ok: false, output: "the command failed" }))), "Answered");
});

test("a deny reads Denied after a reload: the history's denied tool result says so", () => {
  const denied = event({
    type: "tool_finished",
    call_id: "c1",
    ok: false,
    output: "The user denied this action. Do not repeat this call; ask the user what to do instead, or choose another approach.",
  });
  // A fresh window replays the history: the request, then the denied result; no decision was made here.
  assert.equal(outcome(applyEvent(asked(1), denied)), "Denied");
  // A successful result that happens to quote the words is not a denial.
  assert.equal(outcome(applyEvent(asked(1), event({ type: "tool_finished", call_id: "c1", ok: true, output: "The user denied this action." }))), "Answered");
});

test("a request the agent withdraws says so, with its reason, and offers no buttons", () => {
  const withdrawn = applyEvent(asked(4), event({ type: "permission_withdrawn", request_id: 4, reason: "the turn was stopped" }));
  assert.equal(outcome(withdrawn), "Withdrawn: the turn was stopped");
  // Another request's withdrawal leaves this one pending.
  assert.equal(outcome(applyEvent(asked(4), event({ type: "permission_withdrawn", request_id: 5, reason: "x" }))), "pending");
});

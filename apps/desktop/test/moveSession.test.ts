// Moving a session to another project (src/sessions/moveSession.ts): the projects offered, when a
// project's row can take the open session, and the call the daemon gets.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { EnvironmentInfo, SessionMoveResult } from "@imperium/protocol";

import { inNoProject, moveSession, moveTargets, UNSORTED, whyNotHere } from "../src/sessions/moveSession.ts";

const env = (id: string, folders: string[], builtin = false) => ({ id, name: id, folders, builtin }) as EnvironmentInfo;

test("every project but the session's own is offered, Unsorted last", () => {
  const environments = [env("home", [], true), env("a", ["/a"]), env("b", ["/b"]), env("empty", [])];
  assert.deepEqual(
    moveTargets(environments, "a").map(({ value, disabled }) => [value, !!disabled]),
    // Home has no folders of its own and takes a session all the same.
    [["home", false], ["b", false], ["empty", true], [UNSORTED, false]],
  );
  assert.ok(!moveTargets(environments, UNSORTED).some(({ value }) => value === UNSORTED));
});

test("a project's row takes the open session unless it is here, an agent's or archived", () => {
  const open = (summary: { persistent?: boolean; archived?: boolean }) => ({ summary: { persistent: false, archived: false, ...summary }, project: "a" });
  assert.equal(whyNotHere(open({}), "b"), null);
  assert.match(whyNotHere(null, "b") ?? "", /No session is open/);
  assert.match(whyNotHere(open({}), "a") ?? "", /already here/);
  assert.match(whyNotHere(open({ persistent: true }), "b") ?? "", /agent/);
  assert.match(whyNotHere(open({ archived: true }), "b") ?? "", /archived/);
});

test("the move goes through the app's own connection, and Unsorted is no environment", async () => {
  const sent: unknown[] = [];
  const answer: SessionMoveResult = { moved: true, widens: [] };
  const bridge = {
    inside: true,
    invoke: async (command: string, args: Record<string, unknown>) => {
      sent.push([command, args]);
      return answer;
    },
  };
  const page = { call: () => Promise.reject(new Error("the webview's own connection was used")) };
  assert.deepEqual(await moveSession(page, "s1", UNSORTED, ["x"], bridge, "token"), answer);
  assert.deepEqual(sent, [
    ["runtime_user_call", { method: "session.move", params: { session_id: "s1", environment_id: null, accepted: ["x"] }, daemon: "token" }],
  ]);
});

test("only a session moved out of every project has no rules to add to", () => {
  assert.equal(inNoProject({ environment_id: UNSORTED }), true);
  assert.equal(inNoProject({ environment_id: "a" }), false);
});

test("a refusal is told in the daemon's own words", async () => {
  const bridge = {
    inside: true,
    invoke: () => Promise.reject(new Error("imperium-core returned error -32602: This session cannot be moved: a turn is running.")),
  };
  const page = { call: () => Promise.reject(new Error("unused")) };
  await assert.rejects(moveSession(page, "s1", "b", [], bridge, "token"), { message: "This session cannot be moved: a turn is running." });
});

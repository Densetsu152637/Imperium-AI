// What the session logic takes from its app instead of importing it (src/sessions/sessions.ts): the
// model names in notices and the environment lookup behind `snapshotSessions`. Run with
// `pnpm -F @imperium/client test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { AgentEvent, EnvironmentInfo, SessionSummary } from "@imperium/protocol";

import { applyEvent, newSession, snapshotSessions, type EnvironmentLookup } from "../src/sessions/sessions.ts";

const summary = {
  session_id: "s1",
  project_dir: "/work",
  environment_id: "env1",
  folders: ["/work"],
  model: "fake:m",
  title: "One",
  status: "idle",
} as unknown as SessionSummary;

const changed = (from: string | null, to: string): AgentEvent =>
  ({ agent_id: "root", event: { type: "model_changed", from, to } }) as unknown as AgentEvent;

const notices = (state: ReturnType<typeof newSession>): string[] =>
  state.entries.flatMap((entry) => (entry.kind === "notice" ? [entry.message] : []));

test("without a stand-in, notices name a model by its id", () => {
  const state = applyEvent(newSession(summary), changed("a", "b"));
  assert.deepEqual(notices(state), ["Switched model from a to b"]);
});

test("the injected model namer is used for every model a notice mentions", () => {
  const options = { modelName: (model: string) => model.toUpperCase() };
  const switched = applyEvent(newSession(summary), changed("a", "b"), 0, options);
  assert.deepEqual(notices(switched), ["Switched model from A to B"]);
  const set = applyEvent(newSession(summary), changed(null, "b"), 0, options);
  assert.deepEqual(notices(set), ["Model set to B"]);
});

test("snapshotSessions reads an environment's pet through the injected lookup", () => {
  const seen: (string | null | undefined)[] = [];
  const lookup: EnvironmentLookup = (environments, id) => {
    seen.push(id);
    return environments.find((env) => env.id === id) ?? null;
  };
  const environments = [{ id: "env1", pet: "fox" }] as unknown as EnvironmentInfo[];
  const [snapshot] = snapshotSessions([newSession(summary)], environments, lookup);
  assert.equal(snapshot.pet, "fox");
  assert.deepEqual(seen, ["env1"]);
  const [none] = snapshotSessions([newSession(summary)], [], lookup);
  assert.equal(none.pet, null);
});

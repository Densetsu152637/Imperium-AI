// Opening a pet's session: which session a pet is linked to, when a double-click may open, and what
// happens when the app refuses or the pet has no session.

import { test } from "node:test";

import type { SessionSnapshot } from "@imperium/mod-sdk";

import { Nursery } from "../src/nursery.ts";
import type { Deps } from "../src/nursery.ts";
import { OPEN_AFTER_DROP_MS, mayOpen, openSession, opensOnKey } from "../src/open.ts";
import { allDrawn } from "../src/pet.ts";
import { expect } from "./expect.ts";

const T0 = 1_000_000;
const deps: Deps = { envFor: () => ({ catalog: allDrawn(), sleepMs: 60_000, fidget: true }) as never, assign: () => "pet" };
const snap = (sessionId: string, archived = false): SessionSnapshot => ({
  sessionId,
  title: sessionId,
  projectDir: "/p",
  environmentId: null,
  archived,
  pet: null,
  createdAt: null,
  status: "idle",
  agents: [
    { agentId: "root", parentId: null, brief: "", status: "idle" },
    { agentId: "t1", parentId: "root", brief: "x", status: "working" },
  ],
});

test("each pet is linked to its own session", () => {
  const n = new Nursery("nursery", deps);
  n.setResident("pet", "Me", T0);
  n.add("extra1", "pet", "Extra", T0);
  n.snapshots([snap("s1"), snap("s2")], "s2", T0);
  expect(n.sessionOf("session:s1")).toBe("s1");
  expect(n.sessionOf("session:s2")).toBe("s2");
  expect(n.sessionOf([...n.entries.keys()].find((k) => n.entries.get(k)?.kind === "resident")!)).toBe("s2");
  expect(n.sessionOf("extra1")).toBeNull();
  expect(n.sessionOf("nobody")).toBeNull();
});

test("your pet is linked to nothing while no session is selected, and a vanished session links to nothing", () => {
  const n = new Nursery("nursery", deps);
  n.setResident("pet", "Me", T0);
  n.snapshots([snap("s1")], null, T0);
  const mine = [...n.entries.keys()].find((k) => n.entries.get(k)?.kind === "resident")!;
  expect(n.sessionOf(mine)).toBeNull();
  n.snapshots([], null, T0 + 1);
  expect(n.sessionOf("session:s1")).toBeNull();
});

test("in the session nursery a subagent's pet opens its session", () => {
  const n = new Nursery("session", deps);
  n.snapshots([snap("s1")], "s1", T0);
  const keys = [...n.entries.keys()];
  expect(keys.length > 1).toBe(true);
  for (const k of keys) expect(n.sessionOf(k)).toBe("s1");
});

test("a double-click right after a drop is the end of the drag, not an open", () => {
  expect(mayOpen(0, T0)).toBe(true);
  expect(mayOpen(T0, T0 + OPEN_AFTER_DROP_MS - 1)).toBe(false);
  expect(mayOpen(T0, T0 + OPEN_AFTER_DROP_MS)).toBe(true);
});

test("Enter opens; arrows, space and modified Enter do not", () => {
  const key = (k: string, mods: object = {}) => ({ key: k, altKey: false, ctrlKey: false, metaKey: false, ...mods });
  expect(opensOnKey(key("Enter"))).toBe(true);
  expect(opensOnKey(key("Enter", { ctrlKey: true }))).toBe(false);
  expect(opensOnKey(key("ArrowLeft"))).toBe(false);
  expect(opensOnKey(key(" "))).toBe(false);
  expect(opensOnKey(key("Enter", { repeat: true }))).toBe(false);
});

test("openSession asks the app to select the linked session and reports the answer", async () => {
  const n = new Nursery("nursery", deps);
  n.snapshots([snap("s1")], null, T0);
  const asked: string[] = [];
  const ctx = { sessions: { select: async (id: string) => (asked.push(id), true) } };
  expect(await openSession(ctx, n, "session:s1")).toBe(true);
  expect(asked).toEqual(["s1"]);
});

test("a pet with no session, a refused request and a missing permission are quiet no-ops", async () => {
  const n = new Nursery("nursery", deps);
  n.add("extra1", "pet", "Extra", T0);
  n.snapshots([snap("s1")], null, T0);
  const asked: string[] = [];
  const ok = { sessions: { select: async (id: string) => (asked.push(id), true) } };
  expect(await openSession(ok, n, "extra1")).toBe(false);
  expect(await openSession(ok, n, "gone")).toBe(false);
  expect(asked).toEqual([]);
  const refused = { sessions: { select: async () => false } };
  expect(await openSession(refused, n, "session:s1")).toBe(false);
  const denied = { sessions: { select: async () => Promise.reject(new Error("sessions.select needs the sessions:select permission")) } };
  expect(await openSession(denied, n, "session:s1")).toBe(false);
});

// The repository layout file (src/layout/projectFile.ts): what a read of `.imperium/layout.json`
// makes of each answer, which session it is read through, and where the layout sits in the
// precedence (local project layout, then the repository's, then global). Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { PRESET_MAX_CHARS, presetText, makePreset } from "../src/layout/presets.ts";
import { PROJECT_LAYOUT_PATH, projectRoot, readProjectLayout, sessionFor, type FileCaller } from "../src/layout/projectFile.ts";
import { activeShape, editShape, saveOverride, usingRepoLayout, withRepoLayout, type Shapes } from "../src/layout/shapes.ts";

const GLOBAL = { arrangement: [{ id: "main", panels: ["session"] }], hidden: ["usage"], modules: {} };
const REPO = { arrangement: [{ id: "a", panels: ["project-list"] }, { id: "b", panels: ["session"] }], hidden: [], modules: {} };
const ROOTS = {
  roots: [
    { index: 0, label: "scratch", path: "/s", kind: "scratch" },
    { index: 1, label: "app", path: "/p", kind: "worktree" },
  ],
};

/** A caller answering `files.roots` and `files.read`; `read` is the answer or the error to throw. */
const caller = (read: unknown, calls: { method: string; params: unknown }[] = []): FileCaller => ({
  call: (async (method: string, params: unknown) => {
    calls.push({ method, params });
    if (method === "files.roots") return ROOTS;
    if (read instanceof Error) throw read;
    return read;
  }) as unknown as FileCaller["call"],
});
const text = (body: string, extra: object = {}) => ({ kind: "text", size: body.length, modified_ms: 0, etag: "e", text: body, offset: 0, ...extra });

test("the file is read from the first folder or worktree, never the scratch folder", async () => {
  const calls: { method: string; params: unknown }[] = [];
  await readProjectLayout(caller(text(presetText(makePreset(REPO, "Team"))), calls), "s1");
  const read = calls.find((call) => call.method === "files.read");
  assert.deepEqual(read?.params, { session_id: "s1", root: 1, path: PROJECT_LAYOUT_PATH, length: 4 * PRESET_MAX_CHARS + 4 });
  assert.equal(projectRoot([ROOTS.roots[0] as never]), null);
});

test("a valid file is parsed by the preset rules into a shape", async () => {
  const result = await readProjectLayout(caller(text(presetText(makePreset(REPO, "Team")))), "s1");
  assert.equal(result.kind, "found");
  if (result.kind === "found") {
    assert.equal(result.name, "Team");
    assert.deepEqual(result.shape, { ...REPO, hidden: [...REPO.hidden, "files", "terminal"] });
  }
});

test("a missing or unreadable file is no layout, quietly", async () => {
  assert.deepEqual(await readProjectLayout(caller(new Error("no such file")), "s1"), { kind: "none" });
});

test("a file that is not a valid preset, is too large or is not text is ignored with a reason", async () => {
  for (const [file, reason] of [
    [text("{ nope"), /not valid JSON/],
    [text(JSON.stringify({ format: "other", version: 1 })), /not an Imperium layout preset/],
    [text(JSON.stringify({ format: "imperium-layout-preset", version: 2 })), /newer/],
    [text("{}", { next_offset: 65537 }), /too large/],
    [{ ...text(""), kind: "binary", text: undefined }, /not a text file/],
  ] as const) {
    const result = await readProjectLayout(caller(file), "s1");
    assert.equal(result.kind, "invalid");
    if (result.kind === "invalid") assert.match(result.reason, reason);
  }
});

test("a repository file cannot hide the approvals panel, but may hide others", async () => {
  const hiding = { ...REPO, hidden: ["usage", "approvals", "telemetry"] };
  const result = await readProjectLayout(caller(text(presetText(makePreset(hiding, "Team")))), "s1");
  assert.equal(result.kind, "found");
  if (result.kind === "found") assert.deepEqual(result.shape.hidden, ["usage", "telemetry", "files", "terminal"]);
});

test("the open session is used when it belongs to the environment, else the latest of it", () => {
  const session = (id: string, environment: string | null, updatedAt: number) => ({ summary: { session_id: id, environment_id: environment }, updatedAt });
  const all = [session("a", "env", 1), session("b", "env", 5), session("c", "other", 9)];
  assert.equal(sessionFor("env", "a", all), "a");
  assert.equal(sessionFor("env", "c", all), "b");
  assert.equal(sessionFor("env", null, all), "b");
  assert.equal(sessionFor("none", "a", all), null);
  assert.equal(sessionFor(null, "a", all), null);
});

test("precedence: the environment's own layout, then the repository's, then the global one", () => {
  const base: Shapes = { global: GLOBAL, overrides: {} };
  assert.equal(activeShape(base, "env"), GLOBAL);
  const withRepo = withRepoLayout(base, "env", REPO);
  assert.deepEqual(activeShape(withRepo, "env"), REPO);
  assert.equal(activeShape(withRepo, "other"), GLOBAL, "other environments are untouched");
  assert.equal(activeShape(withRepo, null), GLOBAL);
  assert.ok(usingRepoLayout(withRepo, "env"));
  const local = { arrangement: null, hidden: ["agents"], modules: {} };
  const own: Shapes = { ...withRepo, overrides: { env: local } };
  assert.deepEqual(activeShape(own, "env"), local);
  assert.ok(!usingRepoLayout(own, "env"));
  assert.ok(!usingRepoLayout(withRepoLayout(withRepo, "env", null), "env"), "a file that went away stops applying");
});

test("editing under the repository layout makes a local layout and never touches the global one", () => {
  const withRepo = withRepoLayout({ global: GLOBAL, overrides: {} }, "env", REPO);
  const edited = editShape(withRepo, "env", { hidden: ["models"] });
  assert.deepEqual(edited.overrides.env.arrangement, REPO.arrangement);
  assert.deepEqual(edited.overrides.env.hidden, ["models"]);
  assert.deepEqual(edited.global, GLOBAL);
  assert.deepEqual(saveOverride(withRepo, "env").overrides.env, REPO, "saving a project layout copies what is shown");
});

test("withRepoLayout returns the same shapes for the same layout, so a re-read does not re-render", () => {
  const once = withRepoLayout({ global: GLOBAL, overrides: {} }, "env", REPO);
  assert.equal(withRepoLayout(once, "env", { ...REPO }), once);
  assert.equal(withRepoLayout({ global: GLOBAL, overrides: {} }, "env", null).repo?.env, undefined);
});

// The merge dialog's wording and when Merge is offered (src/sessions/merge.ts). Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { MergeRepo, SessionMergeResult } from "@imperium/protocol";

import { canMerge, mergeOutcome } from "../src/sessions/merge.ts";

const repo = (extra: Partial<MergeRepo> = {}): MergeRepo => ({
  repo: "/work",
  changed: [],
  conflicts: [],
  skipped_secrets: [],
  skipped_submodules: [],
  ...extra,
});

const result = (repos: MergeRepo[], extra: Partial<SessionMergeResult> = {}): SessionMergeResult => ({
  merged: false,
  repos,
  archived: false,
  ...extra,
});

test("a clean dry run offers Merge and says how many files change", () => {
  const dry = result([repo({ changed: ["a.txt", "b.txt"] })]);
  assert.equal(canMerge(dry), true);
  const outcome = mergeOutcome(dry);
  assert.equal(outcome.tone, "ok");
  assert.match(outcome.headline, /2 files/);
  assert.deepEqual(outcome.repos[0]?.lines, ["Changed: a.txt", "Changed: b.txt"]);
  assert.match(mergeOutcome(result([repo({ changed: ["a.txt"] })])).headline, /1 file in/);
});

test("a conflict, a secret file or a failed repository blocks Merge and says nothing was written", () => {
  const conflict = result([repo({ changed: ["a.txt"], conflicts: ["b.txt"] })]);
  assert.equal(canMerge(conflict), false);
  assert.match(mergeOutcome(conflict).headline, /1 file changed differently in both.*Nothing was written/);
  assert.ok(mergeOutcome(conflict).repos[0]?.lines.includes("Conflict: b.txt"));

  const secret = result([repo({ skipped_secrets: [".env"] })]);
  assert.equal(canMerge(secret), false);
  assert.match(mergeOutcome(secret).headline, /hold secrets/);

  const failed = result([repo({ error: "git is too old" })]);
  assert.equal(canMerge(failed), false);
  assert.ok(mergeOutcome(failed).repos[0]?.lines[0]?.includes("git is too old"));
});

test("a moved submodule pointer is listed as not moved and does not block Merge", () => {
  const moved = result([repo({ changed: ["a.txt"], skipped_submodules: ["vendor/lib"] })]);
  assert.equal(canMerge(moved), true);
  assert.ok(mergeOutcome(moved).repos[0]?.lines.includes("Submodule, not moved: vendor/lib"));
});

test("nothing to merge, or no files changed, offers no Merge", () => {
  assert.equal(canMerge(null), false);
  assert.equal(canMerge(result([], { nothing_to_merge: "the same folders" })), false);
  assert.equal(canMerge(result([repo()])), false);
  assert.equal(mergeOutcome(result([], { nothing_to_merge: "the same folders" })).tone, "info");
});

test("a finished merge names the checkpoint that undoes it, and an archived branch", () => {
  const done = mergeOutcome(result([repo({ changed: ["a.txt"] })], { merged: true, checkpoint: 4, archived: true }));
  assert.equal(done.tone, "ok");
  assert.match(done.headline, /Merged 1 file/);
  assert.match(done.headline, /checkpoint 4/);
  assert.match(done.headline, /archived/);
  assert.equal(canMerge(result([repo({ changed: ["a.txt"] })], { merged: true })), false);
});

// Settings → Worktrees' notice about the deprecated `sessions.worktree_dir`
// (src/settings/worktreeLocation.ts). Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { WorktreesLocationResult } from "@imperium/protocol";

import { legacyNotice } from "../src/settings/worktreeLocation.ts";

const result = (legacy?: Partial<NonNullable<WorktreesLocationResult["legacy"]>>): WorktreesLocationResult => ({
  location: "custom",
  path: "/trees/{repo}/{branch}",
  moved: false,
  legacy: legacy && { dir: "/trees", source: "user", in_effect: true, custom_path: "/trees/{repo}/{branch}", ...legacy },
});

test("no notice without the old setting", () => {
  assert.equal(legacyNotice(null), null);
  assert.equal(legacyNotice(result()), null);
});

test("the old setting in the user's file can be moved, keeping the same folder", () => {
  const notice = legacyNotice(result({}))!;
  assert.equal(notice.canMove, true);
  assert.equal(notice.reason, null);
  assert.match(notice.text, /same folder/);
  assert.match(notice.text, /\/trees\/\{repo\}\/\{branch\}/);
});

test("from another layer the move is disabled with a reason", () => {
  for (const source of ["env", "app", "project"]) {
    const notice = legacyNotice(result({ source }))!;
    assert.equal(notice.canMove, false, source);
    assert.ok(notice.reason, source);
  }
  const env = legacyNotice(result({ source: "env" }))!;
  assert.match(env.text, /IMPERIUM_SESSIONS__WORKTREE_DIR/);
  // The daemon's own refusal (a [worktrees] key set elsewhere) wins.
  const refused = legacyNotice(result({ refused: "worktrees.location is set by the environment variable X" }))!;
  assert.equal(refused.canMove, false);
  assert.match(refused.reason!, /environment variable X/);
});

test("a superseded old setting says it has no effect", () => {
  const notice = legacyNotice(result({ in_effect: false, custom_path: undefined }))!;
  assert.match(notice.text, /no effect/);
  assert.equal(notice.canMove, true);
});

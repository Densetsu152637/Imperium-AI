// The one-time move to environments adopts only sessions from before environments
// (src/app/foldersFromBefore.ts): never a worktree, never a session that has an environment.

import assert from "node:assert/strict";
import { test } from "node:test";

import { foldersFromBefore } from "../src/app/foldersFromBefore.ts";

const worktree = { path: "/data/worktrees/demo-1a2b3c4d", branch: "imperium/s2", repo: "/work/demo" };

test("only a session with no environment, in its own folder, is adopted", () => {
  const folders = foldersFromBefore([
    { project_dir: "/work/old-project", environment_id: null, worktrees: [] },
    { project_dir: "/work/demo", environment_id: "env-demo", worktrees: [] },
    { project_dir: "/data/worktrees/demo-1a2b3c4d", environment_id: "env-demo", worktrees: [worktree] },
    { project_dir: "/data/worktrees/gone-9f8e7d6c", environment_id: null, worktrees: [worktree] },
  ] as never);
  assert.deepEqual(folders, ["/work/old-project"]);
});

test("a daemon that does not report worktrees still adopts only sessions without an environment", () => {
  assert.deepEqual(foldersFromBefore([{ project_dir: "/a", environment_id: undefined }, { project_dir: "/b", environment_id: "e" }] as never), ["/a"]);
});

// The Worktrees pane's logic (src/worktrees/model.ts): grouping by repository, which actions each
// row offers, and how sizes and distances are worded. Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import type { WorktreeInfo } from "@imperium/protocol";

import { actionsFor, blockedLines, distance, folderName, formatBytes, groupByRepo, holdsWork, ownerLabel, shortRepo } from "../src/worktrees/model.ts";
import { CONFIG_SECTIONS, SECTION_ICONS, SETTINGS_SECTIONS } from "../src/settings/sections.ts";

const row = (extra: Partial<WorktreeInfo> = {}): WorktreeInfo => ({
  path: "/repos/app/.worktrees/imperium-abc",
  repo: "/repos/app",
  branch: "imperium/abc",
  ahead: 0,
  behind: 0,
  dirty: false,
  bytes: 0,
  bytes_capped: false,
  main: false,
  owner: { kind: "session", session_id: "0123456789abcdef" },
  ...extra,
});

const main = (extra: Partial<WorktreeInfo> = {}): WorktreeInfo =>
  row({ path: "/repos/app", branch: "main", main: true, owner: { kind: "external" }, ...extra });

test("rows are grouped by repository, in the order the daemon gave them, and filtered to an environment", () => {
  const rows = [
    main({ environment_id: "e1" }),
    row({ environment_id: "e1" }),
    main({ repo: "/repos/other", path: "/repos/other", environment_id: "e2" }),
    row({ repo: "/repos/other", path: "/repos/other/.worktrees/x", environment_id: "e2" }),
  ];
  const groups = groupByRepo(rows);
  assert.deepEqual(
    groups.map((group) => [group.repo, group.rows.length]),
    [
      ["/repos/app", 2],
      ["/repos/other", 2],
    ],
  );
  assert.equal(groups[0]?.rows[0]?.main, true);
  assert.deepEqual(
    groupByRepo(rows, "e2").map((group) => group.repo),
    ["/repos/other"],
  );
  assert.deepEqual(groupByRepo([], null), []);
});

test("the main checkout offers Open only; it is never synced, merged or removed", () => {
  const actions = actionsFor(main({ dirty: true }));
  assert.equal(actions.open, true);
  assert.equal(actions.sync.enabled, false);
  assert.equal(actions.merge.enabled, false);
  assert.equal(actions.remove.enabled, false);
  assert.match(actions.remove.reason ?? "", /never removed/);
});

test("an external worktree can be opened and removed but not synced or merged", () => {
  const actions = actionsFor(row({ owner: { kind: "external" }, ahead: 2, behind: 1 }));
  assert.equal(actions.open, true);
  assert.equal(actions.sync.enabled, false);
  assert.match(actions.sync.reason ?? "", /did not make/);
  assert.equal(actions.merge.enabled, false);
  assert.equal(actions.remove.enabled, true);
  assert.equal(actions.remove.risky, true);
});

test("a made worktree syncs when behind and merges when it holds work; removing a dirty or unmerged one is risky", () => {
  const level = actionsFor(row());
  assert.equal(level.sync.enabled, false);
  assert.equal(level.merge.enabled, false);
  assert.equal(level.remove.enabled, true);
  assert.equal(level.remove.risky, false);

  const behind = actionsFor(row({ behind: 3 }));
  assert.equal(behind.sync.enabled, true);

  const ahead = actionsFor(row({ ahead: 1, behind: 2, owner: { kind: "writer", session_id: "s1", task_id: "t1" } }));
  assert.equal(ahead.merge.enabled, true);
  assert.equal(ahead.remove.risky, true);
  // A writer's worktree is merged into its delegator; the daemon refuses to sync it.
  assert.equal(ahead.sync.enabled, false);
  assert.match(ahead.sync.reason ?? "", /writer/);

  const dirty = actionsFor(row({ dirty: true }));
  assert.equal(dirty.merge.enabled, true);
  assert.equal(dirty.remove.risky, true);
  assert.equal(holdsWork(row()), false);
  assert.equal(holdsWork(row({ ahead: 1 })), true);
});

test("sizes read as binary units and a capped walk says at least", () => {
  assert.equal(formatBytes(0), "0 B");
  assert.equal(formatBytes(512), "512 B");
  assert.equal(formatBytes(1536), "1.5 KiB");
  assert.equal(formatBytes(5 * 1024 * 1024), "5.0 MiB");
  assert.equal(formatBytes(3 * 1024 ** 3, false), "3.0 GiB");
  assert.equal(formatBytes(150 * 1024 ** 2), "150 MiB");
  assert.equal(formatBytes(2 * 1024 ** 3, true), "at least 2.0 GiB");
});

test("distance, owner and folder wording", () => {
  assert.equal(distance(row()), "level");
  assert.equal(distance(row({ ahead: 2, behind: 1 })), "2 ahead, 1 behind");
  assert.equal(distance(row({ behind: 4 })), "4 behind");
  assert.equal(distance(main()), "main checkout");
  assert.equal(ownerLabel(row()), "Session 01234567");
  assert.equal(ownerLabel(row({ owner: { kind: "writer", session_id: "0123456789", task_id: "t7" } })), "Writer t7 (session 01234567)");
  assert.equal(ownerLabel(row({ owner: { kind: "external" } })), "Not made by Imperium");
  assert.equal(ownerLabel(main()), "Main checkout");
  assert.equal(folderName(String.raw`C:\work\app\.worktrees\x`), "x");
  assert.equal(folderName("/a/b/"), "b");
  assert.equal(shortRepo("/home/me/code/app"), "code/app");
});

test("Settings lists a Worktrees section with its own icon", () => {
  assert.equal(CONFIG_SECTIONS.worktrees, "Worktrees");
  assert.ok(SECTION_ICONS["config:worktrees"]);
  assert.ok(SETTINGS_SECTIONS.some((section) => section.id === "config:worktrees" && section.label === "Worktrees"));
});

test("a row says in words why each action that is off cannot run, led by the action's name", () => {
  // Nothing is off: no line.
  assert.deepEqual(blockedLines(actionsFor(row({ ahead: 1, behind: 2 }))), []);
  // A level worktree of Imperium's: Sync and Merge are off, Remove runs.
  assert.deepEqual(blockedLines(actionsFor(row())), ["Sync: Nothing new on the base line.", "Merge: Nothing to merge."]);
  // The main checkout: all three, in the buttons' order.
  assert.deepEqual(blockedLines(actionsFor(main())), [
    "Sync: The main checkout is the base line.",
    "Merge: Merge branches into the main checkout with git.",
    "Remove: The main checkout is never removed.",
  ]);
  // Every action that is off has a line, whatever the row.
  for (const one of [row(), main(), row({ owner: { kind: "external" }, ahead: 2, behind: 1 }), row({ dirty: true })]) {
    const actions = actionsFor(one);
    const off = [actions.sync, actions.merge, actions.remove].filter((action) => !action.enabled).length;
    assert.equal(blockedLines(actions).length, off);
  }
  // A reason the model forgot still gives a line, not "undefined".
  assert.deepEqual(blockedLines({ open: true, sync: { enabled: false }, merge: { enabled: true }, remove: { enabled: true, risky: false } }), [
    "Sync: Not available.",
  ]);
});

test("the Worktrees pane draws those lines as text in the row, not only in the buttons' tooltips", () => {
  const pane = readFileSync(new URL("../src/panels/WorktreesPanel.tsx", import.meta.url), "utf8");
  assert.match(pane, /const reasons = blockedLines\(actions\);/);
  assert.match(pane, /reasons\.map\(\(line\) => \(\s*<span key=\{line\} className="worktree-reason">\s*\{line\}/);
});

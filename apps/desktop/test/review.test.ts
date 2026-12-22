// The review pane's wording and counting (src/review/review.ts). Run with `pnpm test`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import type { ReviewFile, SessionCheckpoint } from "@imperium/protocol";

import { checkpointLabel, filesIn, lineCounts, lineKind, repoName, reviewBlocked } from "../src/review/review.ts";

const turn: SessionCheckpoint = {
  number: 1,
  at_unix_ms: 0,
  kind: "turn",
  prompt: "Fix the parser\nand its tests",
  repos: [],
  conversation: true,
};

test("checkpoints are named by their number and the message they came before", () => {
  assert.equal(checkpointLabel(turn, true), "#1 · session start · before “Fix the parser”");
  assert.equal(checkpointLabel({ ...turn, number: 3 }, false), "#3 · before “Fix the parser”");
  assert.equal(checkpointLabel({ ...turn, number: 4, kind: "rewind", prompt: "" }, false), "#4 · before a rewind");
  assert.ok(checkpointLabel({ ...turn, prompt: "x".repeat(80) }, false).endsWith("…”"));
});

const file: ReviewFile = {
  id: "f",
  repo: "C:\\work\\app",
  path: "src/a.ts",
  status: "modified",
  binary: false,
  hunks: [
    { id: "1", header: "@@ -1,3 +1,3 @@", old_start: 1, old_lines: 3, new_start: 1, new_lines: 3, lines: [" a", "-b", "+B", "+C", " d"] },
  ],
};

test("diff lines are told apart by their sign and counted", () => {
  assert.equal(lineKind("+x"), "add");
  assert.equal(lineKind("-x"), "del");
  assert.equal(lineKind(" x"), "ctx");
  assert.deepEqual(lineCounts(file), { added: 2, removed: 1 });
});

test("repositories are named by their folder", () => {
  assert.equal(repoName("C:\\work\\app"), "app");
  assert.equal(repoName("/home/me/app/"), "app");
  assert.deepEqual(filesIn([file], "C:\\work\\app"), [file]);
  assert.deepEqual(filesIn([file], "/other"), []);
});

test("the pane says in words why its actions cannot run, the session's turn first", () => {
  assert.equal(reviewBlocked(false, false), null);
  assert.equal(reviewBlocked(false, true), "Working…");
  assert.match(reviewBlocked(true, false) ?? "", /^The session is working/);
  assert.equal(reviewBlocked(true, true), reviewBlocked(true, false));
});

const source = (path: string) => readFileSync(new URL(`../src/panels/${path}`, import.meta.url), "utf8");

test("a file's row keeps its Accept and Reject beside the control that folds it, not inside it", () => {
  const files = source("review/ReviewFiles.tsx");
  // A <summary> is a control: buttons inside it are axe's nested-interactive (J9's old known violation).
  assert.doesNotMatch(files, /<summary\b|<details\b/);
  const fold = files.slice(files.indexOf('className="review-fold"'));
  const tools = fold.indexOf("<HunkTools");
  assert.ok(tools > fold.indexOf("</button>"), "the file's tools come after the fold button closes");
  assert.match(files, /aria-expanded=\{open\} aria-controls=\{bodyId\}/);
});

test("the review pane has no disabled control without its reason in words", () => {
  // No checkpoints: the words, not a disabled select.
  assert.doesNotMatch(source("ReviewPanel.tsx"), /disabled=\{checkpoints\.length === 0\}/);
  assert.match(source("ReviewPanel.tsx"), /\{blocked\}/);
  const commit = source("review/ReviewCommit.tsx");
  assert.equal(commit.match(/disabled=\{blocked !== null\} aria-describedby=\{blocked \? reasonId : undefined\}/g)?.length, 2);
  assert.match(commit, /id=\{reasonId\}/);
});

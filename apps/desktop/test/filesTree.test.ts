// The Files panel's tree without a window (src/files/tree.ts): the rows drawn for the roots and the
// folders listed so far, the order and marks of entries, names drawn with their hidden characters
// written out, the states of a listing, and what each key does. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { FileEntry, FileRoot } from "@imperium/protocol";

import { entryMarks, foldersToRelist, inside, keyAction, nearestRow, nodeKey, parentPath, sortEntries, treeRows, type Listing, type Row } from "../src/files/tree.ts";

const ROOTS: FileRoot[] = [
  { index: 0, label: "demo", path: "/work/demo", kind: "folder" },
  { index: 1, label: "wt", path: "C:\\wt\\one", kind: "worktree" },
];

const entry = (name: string, kind: FileEntry["kind"] = "file", extra: Partial<FileEntry> = {}): FileEntry => ({ name, kind, size: 1, modified_ms: 0, ...extra });
const ok = (entries: FileEntry[], truncated = false): Listing => ({ status: "ok", entries, truncated });

const keys = (rows: Row[]) => rows.map((row) => row.key);

test("folders come first, then files, by name as people sort them", () => {
  const sorted = sortEntries([entry("b.txt"), entry("src", "folder"), entry("A.txt"), entry("file10"), entry("file2"), entry("docs", "folder")]);
  assert.deepEqual(
    sorted.map((one) => one.name),
    ["docs", "src", "A.txt", "b.txt", "file2", "file10"],
  );
});

test("the rows are each root, and under an expanded folder its sorted listing at the next level", () => {
  const listings = new Map<string, Listing>([
    [nodeKey(0, ""), ok([entry("README.md"), entry("src", "folder")])],
    [nodeKey(0, "src"), ok([entry("main.rs")])],
  ]);
  const collapsed = treeRows(ROOTS, new Set([nodeKey(0, "")]), listings);
  assert.deepEqual(keys(collapsed), ["0:", "0:src", "0:README.md", "1:"]);
  const open = treeRows(ROOTS, new Set([nodeKey(0, ""), nodeKey(0, "src")]), listings);
  assert.deepEqual(keys(open), ["0:", "0:src", "0:src/main.rs", "0:README.md", "1:"]);
  const main = open[2] as Extract<Row, { kind: "entry" }>;
  assert.equal(main.level, 3);
  assert.equal(main.parent, "0:src");
  assert.equal(main.openable, true);
  // The place among siblings, for a tree drawn flat.
  assert.deepEqual(
    open.map((row) => [row.position, row.setSize]),
    [
      [1, 2],
      [1, 2],
      [1, 1],
      [2, 2],
      [2, 2],
    ],
  );
});

test("a listing that is being read, failed, empty or cut says so in a row", () => {
  const expanded = new Set([nodeKey(0, ""), nodeKey(1, "")]);
  const loading = treeRows(ROOTS, expanded, new Map());
  assert.deepEqual(
    loading.filter((row) => row.kind === "status").map((row) => (row.kind === "status" ? row.status : "")),
    ["loading", "loading"],
  );
  const failed = treeRows(ROOTS, expanded, new Map<string, Listing>([[nodeKey(0, ""), { status: "error", message: "denied" }], [nodeKey(1, ""), ok([])]]));
  const [error, empty] = failed.filter((row) => row.kind === "status");
  assert.equal(error?.kind === "status" && error.text, "Could not list this folder: denied");
  assert.equal(empty?.kind === "status" && empty.status, "empty");
  const many = Array.from({ length: 2000 }, (_, at) => entry(`f${at}`));
  const cut = treeRows(ROOTS.slice(0, 1), new Set([nodeKey(0, "")]), new Map([[nodeKey(0, ""), ok(many, true)]]));
  const last = cut.at(-1);
  assert.equal(last?.kind === "status" && last.status, "truncated");
  assert.match(last?.kind === "status" ? last.text : "", /first 2,000 entries/);
});

test("names are text with direction and zero-width characters written out, and the row says so", () => {
  const rows = treeRows(ROOTS.slice(0, 1), new Set([nodeKey(0, "")]), new Map([[nodeKey(0, ""), ok([entry("evil\u202Etxt.exe"), entry("plain.txt")])]]));
  const evil = rows.find((row) => row.kind === "entry" && row.path.startsWith("evil"));
  assert.ok(evil?.kind === "entry");
  assert.equal(evil.label, "evil‹U+202E›txt.exe");
  assert.equal(evil.marked, true);
  assert.ok(entryMarks(evil).includes("name has hidden characters"));
  const plain = rows.find((row) => row.kind === "entry" && row.path === "plain.txt");
  assert.ok(plain?.kind === "entry" && !plain.marked && entryMarks(plain).length === 0);
});

test("marks: ignored, links (outside the folder or not) and special files; only files and inside links open", () => {
  const rows = treeRows(
    ROOTS.slice(0, 1),
    new Set([nodeKey(0, "")]),
    new Map([
      [
        nodeKey(0, ""),
        ok([entry("target", "folder", { ignored: true }), entry("out", "link", { link_outside: true }), entry("in", "link"), entry("fifo", "other"), entry("a.txt")]),
      ],
    ]),
  );
  const by = (path: string) => rows.find((row) => row.kind === "entry" && row.path === path) as Extract<Row, { kind: "entry" }>;
  assert.deepEqual(entryMarks(by("target")), ["ignored"]);
  assert.deepEqual(entryMarks(by("out")), ["link to outside the folder"]);
  assert.deepEqual(entryMarks(by("in")), ["link"]);
  assert.deepEqual(entryMarks(by("fifo")), ["special file"]);
  assert.deepEqual(
    ["target", "out", "in", "fifo", "a.txt"].map((path) => by(path).openable),
    [false, false, true, false, true],
  );
  assert.equal(by("target").expandable, true);
  assert.equal(by("out").expandable, false, "a link is never followed as a folder");
});

test("keys: arrows move and expand, Left goes to the parent, Enter opens and moves to the viewer, Space opens and stays", () => {
  const listings = new Map<string, Listing>([
    [nodeKey(0, ""), ok([entry("src", "folder"), entry("a.txt"), entry("out", "link", { link_outside: true })])],
    [nodeKey(0, "src"), { status: "error", message: "no" }],
  ]);
  const closed = treeRows(ROOTS, new Set([nodeKey(0, "")]), listings);
  assert.deepEqual(keyAction(closed, "0:", "ArrowDown"), { kind: "focus", key: "0:src" });
  assert.deepEqual(keyAction(closed, "0:src", "ArrowUp"), { kind: "focus", key: "0:" });
  assert.equal(keyAction(closed, "0:", "ArrowUp"), null);
  assert.deepEqual(keyAction(closed, "0:a.txt", "Home"), { kind: "focus", key: "0:" });
  assert.deepEqual(keyAction(closed, "0:", "End"), { kind: "focus", key: "1:" });
  assert.deepEqual(keyAction(closed, "0:src", "ArrowRight"), { kind: "expand", key: "0:src" });
  assert.deepEqual(keyAction(closed, "0:", "ArrowRight"), { kind: "focus", key: "0:src" }, "into an expanded folder");
  assert.deepEqual(keyAction(closed, "0:", "ArrowLeft"), { kind: "collapse", key: "0:" });
  assert.deepEqual(keyAction(closed, "0:a.txt", "ArrowLeft"), { kind: "focus", key: "0:" });
  assert.equal(keyAction(closed, "0:a.txt", "ArrowRight"), null);
  assert.deepEqual(keyAction(closed, "0:a.txt", "Enter"), { kind: "open", key: "0:a.txt", focusViewer: true });
  assert.deepEqual(keyAction(closed, "0:a.txt", " "), { kind: "open", key: "0:a.txt", focusViewer: false });
  assert.equal(keyAction(closed, "0:out", "Enter"), null, "a link to outside does not open");
  assert.deepEqual(keyAction(closed, "0:src", "Enter"), { kind: "expand", key: "0:src" });
  const open = treeRows(ROOTS, new Set([nodeKey(0, ""), nodeKey(0, "src")]), listings);
  const failure = open.find((row) => row.kind === "status");
  assert.ok(failure);
  assert.deepEqual(keyAction(open, failure.key, "Enter"), { kind: "retry", key: failure.key });
  assert.deepEqual(keyAction(open, failure.key, "ArrowLeft"), { kind: "focus", key: "0:src" });
  assert.deepEqual(keyAction(open, "0:src", "Enter"), { kind: "collapse", key: "0:src" });
  // An unknown focus starts from the first row; other keys do nothing.
  assert.deepEqual(keyAction(open, "gone", "ArrowDown"), { kind: "focus", key: "0:src" });
  assert.equal(keyAction(open, "0:", "x"), null);
  assert.equal(keyAction([], null, "ArrowDown"), null);
});

test("inside, parentPath, and which listed folders a finished edit lists again", () => {
  assert.ok(inside("0:src/a", "0:src"));
  assert.ok(inside("0:src", "0:"));
  assert.ok(inside("0:src#error", "0:src"));
  assert.ok(!inside("0:srcx", "0:src"));
  assert.ok(!inside("1:src", "0:"));
  assert.ok(!inside("0:src", "0:src"));
  assert.equal(parentPath("a/b/c.txt"), "a/b");
  assert.equal(parentPath("c.txt"), "");
  const listings = new Map<string, Listing>([
    [nodeKey(0, ""), ok([])],
    [nodeKey(0, "src"), ok([])],
    [nodeKey(1, "lib"), ok([])],
  ]);
  assert.deepEqual(foldersToRelist(ROOTS, listings, ["/work/demo/src/new.rs"]), ["0:src"]);
  assert.deepEqual(foldersToRelist(ROOTS, listings, ["C:\\wt\\one\\lib\\x.rs"]), ["1:lib"]);
  assert.deepEqual(foldersToRelist(ROOTS, listings, ["./top.txt"]), ["0:"]);
  assert.deepEqual(foldersToRelist(ROOTS, listings, ["/elsewhere/deep/x"]), [], "a folder not listed is listed when it is opened");
});

test("a root named with a hidden character is written out and marked", () => {
  const [root] = treeRows([{ index: 0, label: "demo‮txt", path: "/w", kind: "folder" }], new Set(), new Map());
  assert.ok(root?.kind === "root");
  assert.equal(root.label, "demo‹U+202E›txt");
  assert.equal(root.marked, true);
  const [plain] = treeRows(ROOTS.slice(0, 1), new Set(), new Map());
  assert.ok(plain?.kind === "root" && !plain.marked);
});

test("when the focused row goes away, the keyboard stays on the nearest row before it", () => {
  const expanded = new Set([nodeKey(0, ""), nodeKey(0, "target")]);
  const listings = new Map<string, Listing>([
    [nodeKey(0, ""), ok([entry("src", "folder"), entry("target", "folder", { ignored: true }), entry("a.txt")])],
    [nodeKey(0, "target"), ok([entry("debug", "folder")])],
  ]);
  const before = treeRows(ROOTS, expanded, listings);
  const after = treeRows(ROOTS, expanded, new Map([[nodeKey(0, ""), ok([entry("src", "folder"), entry("a.txt")])]]));
  assert.equal(nearestRow(before, after, "0:target/debug"), "0:src");
  assert.equal(nearestRow(before, after, "0:a.txt"), "0:a.txt", "a row still drawn keeps the keyboard");
  assert.equal(nearestRow(before, after, "gone"), "0:", "an unknown row falls back to the first");
  assert.equal(nearestRow(before, [], "0:src"), null);
});

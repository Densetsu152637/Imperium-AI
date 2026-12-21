// The Files panel's tree, without a window: the rows drawn for the session's roots and the
// folders listed so far (`files.list`, one folder at a time when it is expanded), the marks an
// entry carries, and what each key does in the tree. Pure, so the rules are tested in
// test/filesTree.test.ts; the state and the calls are in treeState.ts, the drawing in treeView.tsx.

import type { FileEntry, FileEntryKind, FileRoot } from "@imperium/protocol";

import { visibleName } from "./content.ts";

/** A folder's listing: being read, read, or failed. */
export type Listing = { status: "loading" } | { status: "ok"; entries: FileEntry[]; truncated: boolean } | { status: "error"; message: string };

/** The key of a folder or file: its root and its path under the root (`""` is the root itself). */
export const nodeKey = (root: number, path: string): string => `${root}:${path}`;

/** The path of `name` inside the folder `folder`. */
export const childPath = (folder: string, name: string): string => (folder === "" ? name : `${folder}/${name}`);

/** The folder that holds `path` (`""` for an entry at the root). */
export function parentPath(path: string): string {
  const cut = path.lastIndexOf("/");
  return cut < 0 ? "" : path.slice(0, cut);
}

/** Whether the row `key` lies under the folder `folder` (a status row's key counts as its folder's). */
export function inside(key: string, folder: string): boolean {
  if (key === folder) return false;
  const base = folder.endsWith(":") ? folder : `${folder}/`;
  return key.startsWith(base) || key.startsWith(`${folder}#`);
}

/** Where a row sits among the rows of its folder, for assistive technology (the rows are drawn flat). */
type Placed = { position: number; setSize: number };

/** The row kinds: a root, an entry of a folder, or a line that says how a folder's listing went. */
export type Row = Placed & (
  | { kind: "root"; key: string; level: 1; root: FileRoot; expanded: boolean; label: string; marked: boolean; parent: null }
  | {
      kind: "entry";
      key: string;
      level: number;
      root: number;
      path: string;
      entry: FileEntryKind;
      /** Drawn as text, with each direction or zero-width character written out (`‹U+202E›`). */
      label: string;
      /** Whether the name holds such a character. */
      marked: boolean;
      ignored: boolean;
      linkOutside: boolean;
      /** A folder; only these expand. */
      expandable: boolean;
      expanded: boolean;
      /** A file the viewer can read: not a folder, a special file or a link that leaves the root. */
      openable: boolean;
      parent: string;
    }
  | { kind: "status"; key: string; level: number; status: "loading" | "error" | "empty" | "truncated"; text: string; root: number; folder: string; parent: string });

/** Folders first, then the rest, each by name as people sort them. */
export function sortEntries(entries: readonly FileEntry[]): FileEntry[] {
  const folder = (entry: FileEntry) => (entry.kind === "folder" ? 0 : 1);
  return [...entries].sort((a, b) => folder(a) - folder(b) || a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" }) || (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
}

/** The words for an entry's marks, read after its name: ignored, a link that leaves the folder, a special file. */
export function entryMarks(entry: Pick<Extract<Row, { kind: "entry" }>, "entry" | "ignored" | "linkOutside" | "marked">): string[] {
  const marks: string[] = [];
  if (entry.linkOutside) marks.push("link to outside the folder");
  else if (entry.entry === "link") marks.push("link");
  if (entry.entry === "other") marks.push("special file");
  if (entry.ignored) marks.push("ignored");
  if (entry.marked) marks.push("name has hidden characters");
  return marks;
}

/** The rows on screen, in order: each root, and under each expanded folder its listing. */
export function treeRows(roots: readonly FileRoot[], expanded: ReadonlySet<string>, listings: ReadonlyMap<string, Listing>): Row[] {
  const rows: Row[] = [];
  const place = { position: 0, setSize: 0 };
  const children = (root: number, folder: string, level: number, parent: string) => {
    const listing = listings.get(nodeKey(root, folder));
    const status = (kind: "loading" | "error" | "empty" | "truncated", text: string) =>
      rows.push({ kind: "status", key: `${nodeKey(root, folder)}#${kind}`, level, status: kind, text, root, folder, parent, ...place });
    if (!listing || listing.status === "loading") {
      status("loading", "Listing…");
      return;
    }
    if (listing.status === "error") {
      status("error", `Could not list this folder: ${listing.message}`);
      return;
    }
    if (listing.entries.length === 0) status("empty", "Empty folder");
    for (const entry of sortEntries(listing.entries)) {
      const path = childPath(folder, entry.name);
      const key = nodeKey(root, path);
      const label = visibleName(entry.name);
      const expandable = entry.kind === "folder";
      const open = expandable && expanded.has(key);
      const linkOutside = entry.link_outside === true;
      rows.push({
        kind: "entry",
        key,
        level,
        root,
        path,
        entry: entry.kind,
        label,
        marked: label !== entry.name,
        ignored: entry.ignored === true,
        linkOutside,
        expandable,
        expanded: open,
        openable: (entry.kind === "file" || entry.kind === "link") && !linkOutside,
        parent,
        ...place,
      });
      if (open) children(root, path, level + 1, key);
    }
    if (listing.truncated) status("truncated", `Showing the first ${listing.entries.length.toLocaleString("en-GB")} entries. Find a file by name to reach the rest.`);
  };
  for (const root of roots) {
    const key = nodeKey(root.index, "");
    const open = expanded.has(key);
    const label = visibleName(root.label);
    rows.push({ kind: "root", key, level: 1, root, expanded: open, label, marked: label !== root.label, parent: null, ...place });
    if (open) children(root.index, "", 2, key);
  }
  // Each row's place among its siblings: those with the same parent.
  const sizes = new Map<string | null, number>();
  for (const row of rows) sizes.set(row.parent, (sizes.get(row.parent) ?? 0) + 1);
  const seen = new Map<string | null, number>();
  return rows.map((row) => {
    const position = (seen.get(row.parent) ?? 0) + 1;
    seen.set(row.parent, position);
    return { ...row, position, setSize: sizes.get(row.parent) ?? 1 };
  });
}

/**
 * The row the keyboard stays on when `focused` is no longer drawn (a relist or Show ignored took
 * it away): the nearest row before it that is still there, else the first row.
 */
export function nearestRow(before: readonly Row[], rows: readonly Row[], focused: string | null): string | null {
  if (focused !== null && rows.some((row) => row.key === focused)) return focused;
  const shown = new Set(rows.map((row) => row.key));
  const at = before.findIndex((row) => row.key === focused);
  for (let index = at - 1; index >= 0; index -= 1) {
    const key = before[index]!.key;
    if (shown.has(key)) return key;
  }
  return rows[0]?.key ?? null;
}

/** What a key does on the focused row. */
export type TreeAction =
  | { kind: "focus"; key: string }
  | { kind: "expand"; key: string }
  | { kind: "collapse"; key: string }
  /** Open a file; `focusViewer` moves the keyboard to the viewer (Enter), Space leaves it in the tree. */
  | { kind: "open"; key: string; focusViewer: boolean }
  | { kind: "retry"; key: string }
  | null;

/**
 * The WAI-ARIA tree pattern's keys: Up and Down move between rows; Right expands a folder, or
 * moves into an expanded one; Left collapses, or moves to the parent; Home and End go to the first
 * and last row; Enter opens a file and moves to the viewer, Space opens it and stays, and either
 * expands or collapses a folder and tries a failed listing again.
 */
export function keyAction(rows: readonly Row[], focused: string | null, key: string): TreeAction {
  if (rows.length === 0) return null;
  const at = Math.max(0, rows.findIndex((row) => row.key === focused));
  const row = rows[at]!;
  const isFolder = row.kind === "root" || (row.kind === "entry" && row.expandable);
  const expanded = row.kind !== "status" && row.expanded;
  switch (key) {
    case "ArrowDown":
      return at + 1 < rows.length ? { kind: "focus", key: rows[at + 1]!.key } : null;
    case "ArrowUp":
      return at > 0 ? { kind: "focus", key: rows[at - 1]!.key } : null;
    case "Home":
      return { kind: "focus", key: rows[0]!.key };
    case "End":
      return { kind: "focus", key: rows[rows.length - 1]!.key };
    case "ArrowRight":
      if (!isFolder) return null;
      if (!expanded) return { kind: "expand", key: row.key };
      return rows[at + 1]?.parent === row.key ? { kind: "focus", key: rows[at + 1]!.key } : null;
    case "ArrowLeft":
      if (isFolder && expanded) return { kind: "collapse", key: row.key };
      return row.parent !== null ? { kind: "focus", key: row.parent } : null;
    case "Enter":
    case " ":
      if (row.kind === "status") return row.status === "error" ? { kind: "retry", key: row.key } : null;
      if (isFolder) return expanded ? { kind: "collapse", key: row.key } : { kind: "expand", key: row.key };
      if (row.kind === "entry" && row.openable) return { kind: "open", key: row.key, focusViewer: key === "Enter" };
      return null;
    default:
      return null;
  }
}

/** The folders a finished edit may have changed: the folder of each edited path that is listed. */
export function foldersToRelist(roots: readonly FileRoot[], listings: ReadonlyMap<string, Listing>, edited: readonly string[]): string[] {
  const keys = new Set<string>();
  for (const raw of edited) {
    const path = raw.replace(/\\/g, "/");
    for (const root of roots) {
      const base = root.path.replace(/\\/g, "/").replace(/\/+$/, "");
      const relative = path.startsWith(`${base}/`) ? path.slice(base.length + 1) : path.replace(/^\.\//, "");
      const key = nodeKey(root.index, parentPath(relative));
      if (listings.has(key)) keys.add(key);
    }
  }
  return [...keys];
}

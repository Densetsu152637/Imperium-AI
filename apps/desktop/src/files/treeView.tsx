// The Files panel's tree: the WAI-ARIA tree pattern over the rows tree.ts lays out. One row is in
// the tab order (the one the keyboard is on); the arrow keys move between rows and expand and
// collapse folders, Enter opens a file and moves to the viewer, Space opens it and stays. Names are
// text, with direction and zero-width characters written out, and an entry's marks (ignored, a link
// to outside the folder, a special file) are words beside it, never colour alone.

import { ChevronDown, ChevronRight, File, FileQuestion, Folder, FolderOpen, Link2, Link2Off } from "lucide-react";
import { useEffect, useRef, type CSSProperties, type KeyboardEvent, type Ref } from "react";

import { entryMarks, keyAction, type Row } from "./tree.ts";
import type { TreeModel } from "./treeState.ts";

/** The DOM id of a row, so a key can find its element. */
const rowId = (base: string, key: string) => `${base}-${encodeURIComponent(key)}`;

export function TreeView({
  tree,
  openKey,
  onOpen,
  treeRef,
  idBase,
}: {
  tree: TreeModel;
  /** The key of the file on screen, drawn selected. */
  openKey: string | null;
  onOpen(root: number, path: string, focusViewer: boolean): void;
  treeRef?: Ref<HTMLUListElement>;
  idBase: string;
}) {
  const { rows, focused } = tree;
  const moved = useRef(false);
  /** The tree holds the keyboard; kept when the focused row is removed from under it. */
  const holds = useRef(false);
  const list = useRef<HTMLUListElement | null>(null);

  // The focus follows the row the keyboard moved to (not on a render the keyboard did not cause).
  useEffect(() => {
    if (!moved.current || focused === null) return;
    moved.current = false;
    document.getElementById(rowId(idBase, focused))?.focus();
  }, [focused, idBase, rows]);

  // A relist that removed the focused row: the keyboard moves to the row that took its place.
  useEffect(() => {
    if (!holds.current || focused === null) return;
    const active = document.activeElement;
    if (active !== null && active !== document.body) return;
    document.getElementById(rowId(idBase, focused))?.focus();
  }, [focused, idBase, rows]);

  const act = (row: Row | undefined, key: string): boolean => {
    const action = keyAction(rows, row?.key ?? focused, key);
    if (!action) return false;
    if (action.kind === "focus") {
      moved.current = true;
      tree.setFocused(action.key);
    } else if (action.kind === "expand") tree.expand(action.key);
    else if (action.kind === "collapse") {
      moved.current = true;
      tree.collapse(action.key);
    } else if (action.kind === "retry") {
      const target = rows.find((one) => one.key === action.key);
      if (target?.kind === "status") tree.retry(target.root, target.folder);
    } else {
      const target = rows.find((one) => one.key === action.key);
      if (target?.kind === "entry") onOpen(target.root, target.path, action.focusViewer);
    }
    return true;
  };

  const onKeyDown = (event: KeyboardEvent<HTMLUListElement>) => {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    const row = rows.find((one) => one.key === focused);
    if (act(row, event.key)) {
      event.preventDefault();
      event.stopPropagation();
    }
  };

  const click = (row: Row) => {
    tree.setFocused(row.key);
    if (row.kind === "status") {
      if (row.status === "error") tree.retry(row.root, row.folder);
      return;
    }
    if (row.kind === "root" || row.expandable) {
      if (row.expanded) tree.collapse(row.key);
      else tree.expand(row.key);
      return;
    }
    if (row.openable) onOpen(row.root, row.path, false);
  };

  return (
    <ul
      ref={(element) => {
        list.current = element;
        if (typeof treeRef === "function") treeRef(element);
        else if (treeRef) treeRef.current = element;
      }}
      role="tree"
      aria-label="Folders of the session"
      className="files-tree"
      onKeyDown={onKeyDown}
      onFocus={() => void (holds.current = true)}
      onBlur={(event) => {
        const left = event.target;
        // Focus that moved elsewhere lets go; a row removed under the focus (focus fell to the page) does not.
        window.setTimeout(() => {
          if (list.current?.contains(document.activeElement)) return;
          if (left.isConnected || (document.activeElement !== null && document.activeElement !== document.body)) holds.current = false;
        }, 0);
      }}
    >
      {rows.map((row) => (
        <TreeRow
          key={row.key}
          row={row}
          id={rowId(idBase, row.key)}
          focused={row.key === focused}
          selected={row.key === openKey}
          onClick={() => click(row)}
          onFocus={() => row.key !== focused && tree.setFocused(row.key)}
        />
      ))}
    </ul>
  );
}

function TreeRow({ row, id, focused, selected, onClick, onFocus }: { row: Row; id: string; focused: boolean; selected: boolean; onClick(): void; onFocus(): void }) {
  const indent = { "--tree-level": row.level } as CSSProperties;
  if (row.kind === "status") {
    return (
      <li id={id} role="treeitem" aria-level={row.level} aria-setsize={row.setSize} aria-posinset={row.position} tabIndex={focused ? 0 : -1} aria-disabled={row.status !== "error"} className={`files-tree-row files-tree-status files-tree-${row.status}`} style={indent} onClick={onClick} onFocus={onFocus}>
        {row.status === "error" ? (
          <span role="alert">
            {row.text} <span className="files-tree-retry">Try again</span>
          </span>
        ) : (
          <span className="muted">{row.text}</span>
        )}
      </li>
    );
  }
  const folder = row.kind === "root" || row.expandable;
  const marks = row.kind === "entry" ? entryMarks(row) : row.marked ? ["name has hidden characters"] : [];
  const Icon = row.kind === "root" ? (row.expanded ? FolderOpen : Folder) : row.entry === "folder" ? (row.expanded ? FolderOpen : Folder) : row.linkOutside ? Link2Off : row.entry === "link" ? Link2 : row.entry === "other" ? FileQuestion : File;
  const Chevron = row.expanded ? ChevronDown : ChevronRight;
  const unavailable = row.kind === "entry" && !folder && !row.openable;
  return (
    <li
      id={id}
      role="treeitem"
      aria-level={row.level}
      aria-setsize={row.setSize}
      aria-posinset={row.position}
      aria-expanded={folder ? row.expanded : undefined}
      aria-selected={row.kind === "entry" && row.openable ? selected : undefined}
      aria-disabled={unavailable || undefined}
      tabIndex={focused ? 0 : -1}
      className={`files-tree-row${row.kind === "root" ? " files-tree-root" : ""}${row.kind === "entry" && row.ignored ? " files-tree-ignored" : ""}`}
      style={indent}
      onClick={onClick}
      onFocus={onFocus}
    >
      <span className="files-tree-twisty" aria-hidden="true">
        {folder && <Chevron />}
      </span>
      <Icon className="files-tree-icon" aria-hidden="true" />
      <span className="files-tree-name">{row.label}</span>
      {marks.length > 0 && <span className="files-tree-marks muted">{marks.join(" · ")}</span>}
    </li>
  );
}

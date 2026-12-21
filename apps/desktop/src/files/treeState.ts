// The Files panel tree's state: which folders are expanded, what each listed folder holds
// (`files.list`, read when a folder is first expanded), *Show ignored*, and the row the keyboard is
// on. A switch to another session starts from that session's roots with only the first expanded.
// Listings are read again on *Refresh*, when *Show ignored* changes, and for the folder of a file a
// finished `write_file` or `edit_file` names. Nothing is listed while the panel is closed or the
// daemon is away; what was listed stays on screen.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { FileRoot, FilesListResult } from "@imperium/protocol";

import { foldersToRelist, inside, nearestRow, nodeKey, treeRows, type Listing, type Row } from "./tree.ts";

export type TreeModel = {
  rows: Row[];
  showIgnored: boolean;
  setShowIgnored(show: boolean): void;
  focused: string | null;
  setFocused(key: string): void;
  expand(key: string): void;
  collapse(key: string): void;
  /** Lists again every folder listed so far. */
  relist(): void;
  /** Lists one folder again, after a failure. */
  retry(root: number, folder: string): void;
};

type Lister = (root: number, path: string, showIgnored: boolean) => Promise<FilesListResult>;

const failureText = (failure: unknown): string => (failure instanceof Error ? failure.message : String(failure));

/** The path and root a folder key stands for. */
function splitKey(key: string): { root: number; path: string } {
  const cut = key.indexOf(":");
  return { root: Number(key.slice(0, cut)), path: key.slice(cut + 1) };
}

export function useTree({
  sessionId,
  roots,
  list,
  active,
  edited,
}: {
  sessionId: string | null;
  roots: FileRoot[] | null;
  /** Null while the daemon is away. */
  list: Lister | null;
  active: boolean;
  /** The paths finished edits named, in order; a new one lists its folder again. */
  edited: readonly string[];
}): TreeModel {
  const [expanded, setExpanded] = useState<ReadonlySet<string>>(new Set());
  const [listings, setListings] = useState<ReadonlyMap<string, Listing>>(new Map());
  const [showIgnored, setShowIgnoredState] = useState(false);
  const [focused, setFocused] = useState<string | null>(null);
  /** Each folder's latest request: an older answer is dropped. */
  const tickets = useRef(new Map<string, number>());
  const counter = useRef(0);
  const sessionRef = useRef(sessionId);
  const listingsRef = useRef(listings);
  listingsRef.current = listings;

  // Another session has other folders: start again from its roots.
  useEffect(() => {
    sessionRef.current = sessionId;
    tickets.current.clear();
    setListings(new Map());
    setExpanded(new Set());
    setFocused(null);
  }, [sessionId]);

  // The first root is open when the roots arrive.
  useEffect(() => {
    const first = roots?.[0];
    if (first) setExpanded((old) => (old.size === 0 ? new Set([nodeKey(first.index, "")]) : old));
  }, [roots]);

  const fetchFolder = useCallback(
    (key: string, keepShown: boolean) => {
      if (!list || !sessionId) return;
      const { root, path } = splitKey(key);
      const ticket = (counter.current += 1);
      tickets.current.set(key, ticket);
      if (!keepShown) setListings((old) => new Map(old).set(key, { status: "loading" }));
      list(root, path, showIgnored)
        .then((result): Listing => ({ status: "ok", entries: result.entries, truncated: result.truncated }))
        .catch((failure: unknown): Listing => ({ status: "error", message: failureText(failure) }))
        .then((listing) => {
          if (sessionRef.current !== sessionId || tickets.current.get(key) !== ticket) return;
          setListings((old) => new Map(old).set(key, listing));
        });
    },
    [list, sessionId, showIgnored],
  );

  // An expanded folder with no listing yet is listed when the panel is on screen and connected.
  useEffect(() => {
    if (!active || !list) return;
    for (const key of expanded) if (!listingsRef.current.has(key)) fetchFolder(key, false);
  }, [active, list, expanded, listings, fetchFolder]);

  const relist = useCallback(() => {
    for (const key of listingsRef.current.keys()) fetchFolder(key, true);
  }, [fetchFolder]);

  // *Show ignored* changes every listing.
  const ignoredRef = useRef(showIgnored);
  useEffect(() => {
    if (ignoredRef.current === showIgnored) return;
    ignoredRef.current = showIgnored;
    relist();
  }, [showIgnored, relist]);

  // A finished edit lists the folder of the file it names again.
  const seen = useRef<{ sessionId: string | null; count: number }>({ sessionId: null, count: 0 });
  useEffect(() => {
    const before = seen.current;
    seen.current = { sessionId, count: edited.length };
    if (before.sessionId !== sessionId || edited.length <= before.count || !roots || !active) return;
    for (const key of foldersToRelist(roots, listingsRef.current, edited.slice(before.count))) fetchFolder(key, true);
  }, [edited, sessionId, roots, active, fetchFolder]);

  const rows = useMemo(() => treeRows(roots ?? [], expanded, listings), [roots, expanded, listings]);

  // The row the keyboard is on stays a row on screen: a collapsed folder's child hands it to the folder.
  // A row that went away hands the keyboard to the nearest one still drawn, and that row is kept.
  const drawn = useRef<Row[]>([]);
  const focusedRow = useMemo(() => nearestRow(drawn.current, rows, focused), [rows, focused]);
  useEffect(() => {
    drawn.current = rows;
    if (focusedRow !== focused) setFocused(focusedRow);
  }, [rows, focusedRow, focused]);

  return {
    rows,
    showIgnored,
    setShowIgnored: setShowIgnoredState,
    focused: focusedRow,
    setFocused,
    expand: useCallback((key: string) => setExpanded((old) => new Set(old).add(key)), []),
    collapse: useCallback((key: string) => {
      setExpanded((old) => {
        const next = new Set(old);
        next.delete(key);
        return next;
      });
      setFocused((old) => (old !== null && inside(old, key) ? key : old));
    }, []),
    relist,
    retry: useCallback((root: number, folder: string) => fetchFolder(nodeKey(root, folder), false), [fetchFolder]),
  };
}

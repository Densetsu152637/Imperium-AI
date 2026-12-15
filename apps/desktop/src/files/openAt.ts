// The one way other parts of the app open a file in the Files panel: `openAt(root, path, line,
// column)`. `root` is an index from `files.roots` of the open session, `path` is relative to that
// root, `line` and `column` count from 1. The request waits here until the panel takes it, so a
// call made while the panel is closed opens it and then lands on the line. Stages 7b and 8 (the
// tree, links in the transcript, Review rows) call it.

import { cell } from "../shared/cell.ts";

export type OpenRequest = { root: number; path: string; line?: number; column?: number };

type Listener = () => void;

const listeners = new Set<Listener>();
const pending = cell<OpenRequest | null>(null);
/** Whether a session is open; the app reports it (`setOpenAtSession`). Starts true so a caller that never reports it behaves as before. */
const sessionOpen = cell(true);

/** Asks the Files panel to show `path` of root `root`, at `line` and `column` when given. Shows the panel if it is closed. Does nothing when no session is open. */
export function openAt(root: number, path: string, line?: number, column?: number): void {
  if (!sessionOpen.get()) return;
  pending.set({ root, path, ...(line !== undefined ? { line } : {}), ...(column !== undefined ? { column } : {}) });
  for (const listener of [...listeners]) listener();
}

/** Calls `listener` whenever a request arrives (the app opens the panel); returns the way to stop. */
export function onOpenRequest(listener: Listener): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

/** The waiting request, if any, and forgets it. */
export function takeOpenRequest(): OpenRequest | null {
  const request = pending.get();
  pending.set(null);
  return request;
}

/** Whether a request waits. */
export function hasOpenRequest(): boolean {
  return pending.get() !== null;
}

/** Tells the module whether a session is open: a request made with none is dropped, and one waiting when the last session closes is forgotten, so neither lands in the next session. */
export function setOpenAtSession(open: boolean): void {
  sessionOpen.set(open);
  if (!open) pending.set(null);
}

// The one way other parts of the app open a file in the Files panel: `openAt(root, path, line,
// column)`. `root` is an index from `files.roots` of the open session, `path` is relative to that
// root, `line` and `column` count from 1. The request waits here until the panel takes it, so a
// call made while the panel is closed opens it and then lands on the line. Links in the transcript
// and the terminal, and Review rows, call it. The way back is `openDiff(path)`: the Review panel, at
// the diff of the file with that full path.

import { cell } from "../shared/cell.ts";

export type OpenRequest = { root: number; path: string; line?: number; column?: number };

/** The panel a request is for. */
export type RequestPanel = "files" | "review";

type Listener = (panel: RequestPanel) => void;

const listeners = new Set<Listener>();
const pending = cell<OpenRequest | null>(null);
const pendingDiff = cell<string | null>(null);
/** Whether a session is open; the app reports it (`setOpenAtSession`). Starts true so a caller that never reports it behaves as before. */
const sessionOpen = cell(true);

const announce = (panel: RequestPanel): void => {
  for (const listener of [...listeners]) listener(panel);
};

/** Asks the Files panel to show `path` of root `root`, at `line` and `column` when given. Shows the panel if it is closed. Does nothing when no session is open. */
export function openAt(root: number, path: string, line?: number, column?: number): void {
  if (!sessionOpen.get()) return;
  pending.set({ root, path, ...(line !== undefined ? { line } : {}), ...(column !== undefined ? { column } : {}) });
  announce("files");
}

/** Asks the Review panel to show the diff of the file with the full path `path`. Shows the panel if it is closed. Does nothing when no session is open. */
export function openDiff(path: string): void {
  if (!sessionOpen.get()) return;
  pendingDiff.set(path);
  announce("review");
}

/** Calls `listener` whenever a request arrives (the app opens the panel it is for); returns the way to stop. */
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

/** The full path of the file whose diff was asked for, if any, and forgets it. */
export function takeDiffRequest(): string | null {
  const path = pendingDiff.get();
  pendingDiff.set(null);
  return path;
}

/** Whether a request for the Files panel waits. */
export function hasOpenRequest(): boolean {
  return pending.get() !== null;
}

/** Tells the module whether a session is open: a request made with none is dropped, and one waiting when the last session closes is forgotten, so neither lands in the next session. */
export function setOpenAtSession(open: boolean): void {
  sessionOpen.set(open);
  if (open) return;
  pending.set(null);
  pendingDiff.set(null);
}

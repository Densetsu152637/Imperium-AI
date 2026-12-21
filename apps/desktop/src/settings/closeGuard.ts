// The one way to close Settings from outside it (the Settings shortcut, the title-bar gear). The
// open Settings window registers its guard here, which asks before unsaved drafts are lost and
// runs `then` once closing may go on; with no window registered, `then` runs at once.

import { cell } from "../shared/cell.ts";

/** Closes Settings when allowed, then runs `then` (which hides it, and may open something else). */
export type SettingsCloser = (then: () => void) => void;

const registered = cell<SettingsCloser | null>(null);

/** Registers the open window's guard; returns the call that withdraws it. */
export function registerSettingsCloser(closer: SettingsCloser): () => void {
  registered.set(closer);
  return () => {
    if (registered.get() === closer) registered.set(null);
  };
}

/** Asks the open Settings window to close, then runs `then`; runs it at once when none is open. */
export function requestSettingsClose(then: () => void): void {
  const closer = registered.get();
  if (closer) closer(then);
  else then();
}

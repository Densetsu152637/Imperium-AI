// `useState` for unsent input: the value belongs to `key`, not to the component (keptDrafts.ts).

import { useCallback, useSyncExternalStore } from "react";

import { kept, type Next } from "./keptDrafts";

/** `fallback` must be the same value on every render (a constant). */
export function useKept<T>(key: string, fallback: T): [T, (next: Next<T>) => void] {
  const value = useSyncExternalStore(kept.subscribe, () => kept.read(key, fallback));
  // A setter stays bound to its key, so a late upload or a failed send lands where it began.
  const set = useCallback((next: Next<T>) => kept.write(key, next, fallback), [key, fallback]);
  return [value, set];
}

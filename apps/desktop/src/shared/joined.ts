// Which rows of a list joined it after it was first shown, so only those animate in (docs/22,
// Motion): the rows a list starts with, and every row of a list that mounts again, appear at once.

import { useRef } from "react";

/** What a list has shown: nothing yet (`null`), or the keys seen and those that joined later. */
export type Joined = { seen: ReadonlySet<string>; joined: ReadonlySet<string> } | null;

/**
 * The list's record after showing `keys`. The first rows it shows are its start, not arrivals (an
 * empty list is still waiting for its data); any key first seen after that joined. Returns the
 * same record when nothing is new, so it is safe to call on every render.
 */
export function afterShowing(before: Joined, keys: readonly string[]): Joined {
  if (before === null) return keys.length === 0 ? null : { seen: new Set(keys), joined: new Set() };
  const arrived = keys.filter((key) => !before.seen.has(key));
  return arrived.length === 0 ? before : { seen: new Set([...before.seen, ...arrived]), joined: new Set([...before.joined, ...arrived]) };
}

const NONE: ReadonlySet<string> = new Set();

/** The keys that joined the list since it mounted; give a row the `joined` class when its key is one. */
export function useJoined(keys: readonly string[]): ReadonlySet<string> {
  const record = useRef<Joined>(null);
  // Derived from what was rendered before; the same keys give the same record, so a repeated render changes nothing.
  record.current = afterShowing(record.current, keys);
  return record.current?.joined ?? NONE;
}

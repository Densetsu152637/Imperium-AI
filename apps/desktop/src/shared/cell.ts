// A named holder for one value that changes over time: the single place module state is
// mutated, so the rest of a module reads and writes it through `get` and `set` and a test can
// make its own. Prefer a pure function or React state; use a cell for state that must outlive
// a component (a cache, a store behind `useSyncExternalStore`, a one-shot slot).

export type Cell<T> = Readonly<{ get: () => T; set: (value: T) => void }>;

/** A cell holding `initial`. */
export function cell<T>(initial: T): Cell<T> {
  let value = initial;
  return {
    get: () => value,
    set: (next) => {
      value = next;
    },
  };
}

/** A counter: each call returns the next number, from `start + 1`. */
export function sequence(start = 0): () => number {
  let last = start;
  return () => ++last;
}

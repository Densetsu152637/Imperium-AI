// What the user has typed and attached but not sent, kept by session (and subagent) for the life of
// the window, so that showing another session never discards it.

/** A new value, or how to make it from the current one (as React's state setters take). */
export type Next<T> = T | ((current: T) => T);

export type KeptStore = {
  read: <T>(key: string, fallback: T) => T;
  write: <T>(key: string, next: Next<T>, fallback: T) => void;
  subscribe: (listener: () => void) => () => void;
};

export function createKeptStore(): KeptStore {
  const values = new Map<string, unknown>();
  const listeners = new Set<() => void>();
  const read = <T>(key: string, fallback: T): T => (values.has(key) ? (values.get(key) as T) : fallback);
  return {
    read,
    write: <T>(key: string, next: Next<T>, fallback: T) => {
      const current = read(key, fallback);
      const value = typeof next === "function" ? (next as (current: T) => T)(current) : next;
      if (Object.is(value, current)) return;
      values.set(key, value);
      listeners.forEach((listener) => listener());
    },
    subscribe: (listener) => {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
  };
}

/** The window's own store. */
export const kept = createKeptStore();

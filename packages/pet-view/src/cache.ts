// A bounded cache of decoded strips, so a client fetches each animation once.

/** Least recently used first out. `maxEntries` is at least 1. */
export class StripCache<Value> {
  readonly #entries = new Map<string, Value>();
  readonly #maxEntries: number;

  constructor(maxEntries: number) {
    this.#maxEntries = Math.max(1, Math.floor(maxEntries));
  }

  static key(petId: string, animation: string): string {
    return JSON.stringify([petId, animation]);
  }

  get size(): number {
    return this.#entries.size;
  }

  has(petId: string, animation: string): boolean {
    return this.#entries.has(StripCache.key(petId, animation));
  }

  /** Returns the strip and marks it recently used. */
  get(petId: string, animation: string): Value | undefined {
    const key = StripCache.key(petId, animation);
    const value = this.#entries.get(key);
    if (value !== undefined) {
      this.#entries.delete(key);
      this.#entries.set(key, value);
    }
    return value;
  }

  /** Stores a strip, evicting the least recently used ones beyond the bound. */
  set(petId: string, animation: string, value: Value): void {
    const key = StripCache.key(petId, animation);
    this.#entries.delete(key);
    this.#entries.set(key, value);
    while (this.#entries.size > this.#maxEntries) {
      const oldest = this.#entries.keys().next();
      if (oldest.done) break;
      this.#entries.delete(oldest.value);
    }
  }

  /** Drops every strip of one pet (it was reinstalled or deselected). */
  deletePet(petId: string): void {
    for (const key of [...this.#entries.keys()]) {
      if ((JSON.parse(key) as [string, string])[0] === petId) this.#entries.delete(key);
    }
  }

  clear(): void {
    this.#entries.clear();
  }
}

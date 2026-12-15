// Runs parses in the worker with a time bound: a parse that takes longer than `PARSE_TIMEOUT_MS`
// ends the worker (a fresh one serves the next parse) and answers "too complex". One parse runs
// at a time; a newer request replaces one still waiting, and one still running is ended, because
// only the latest text is shown. The worker is any object with `postMessage`, `terminate` and an
// `onmessage` slot, so the tests run the real parse in a Node worker thread.

import type { ParseResult } from "./parse.ts";

export const PARSE_TIMEOUT_MS = 2000;

export type WorkerLike = {
  postMessage(message: unknown): void;
  terminate(): void;
  onmessage: ((event: { data: unknown }) => void) | null;
  onerror?: ((event: unknown) => void) | null;
};

export type ParseHost = {
  /** Parses `source`; resolves null when a newer parse replaced this one. */
  parse(source: string, prefix: string): Promise<ParseResult | null>;
  dispose(): void;
};

type Pending = { id: number; resolve: (result: ParseResult | null) => void; timer: ReturnType<typeof setTimeout> };

export function createParseHost(spawn: () => WorkerLike, timeoutMs: number = PARSE_TIMEOUT_MS): ParseHost {
  let worker: WorkerLike | null = null;
  let pending: Pending | null = null;
  let next = 0;

  const stop = () => {
    worker?.terminate();
    worker = null;
  };
  const settle = (result: ParseResult | null) => {
    const current = pending;
    if (!current) return;
    pending = null;
    clearTimeout(current.timer);
    current.resolve(result);
  };
  const start = (): WorkerLike => {
    const created = spawn();
    created.onmessage = (event) => {
      const data = event.data as { id: number; result: ParseResult };
      if (pending && data.id === pending.id) settle(data.result);
    };
    created.onerror = () => {
      stop();
      settle({ kind: "too-complex", reason: "The preview stopped while reading it." });
    };
    return created;
  };

  return {
    parse(source, prefix) {
      if (pending) {
        // Only the latest text matters: end the parse in flight.
        stop();
        settle(null);
      }
      worker ??= start();
      const id = ++next;
      return new Promise((resolve) => {
        const timer = setTimeout(() => {
          stop();
          settle({ kind: "too-complex", reason: "It takes too long to read." });
        }, timeoutMs);
        pending = { id, resolve, timer };
        worker!.postMessage({ id, source, prefix });
      });
    },
    dispose() {
      stop();
      settle(null);
    },
  };
}

/** The app's worker: the bundled chunk of worker.ts. */
export function browserWorker(): WorkerLike {
  return new Worker(new URL("./worker.ts", import.meta.url), { type: "module" }) as unknown as WorkerLike;
}

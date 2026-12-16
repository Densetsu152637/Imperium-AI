// The window's side of the full-size picture: one worker (worker.ts) per window, started when
// the first picture is asked for, and one answer per request. An engine without workers or
// `OffscreenCanvas` has no full-size picture, and the window keeps the small one.

import type { Layer } from "./gradients.ts";
import { reasonOf, type Drawn, type Size } from "./picture.ts";

/** Draws full-size pictures off the window's thread. `stop` ends the worker; requests still open are never answered. */
export type FullPainter = Readonly<{ draw: (layers: readonly Layer[], size: Size) => Promise<Drawn>; stop: () => void }>;

type Answer = { id: number; drawn: Drawn };

/** Whether this window can draw off its thread at all; the worker itself answers for its own side. */
export const canPaintOffThread = (view: Window & typeof globalThis): boolean => typeof view.Worker === "function" && typeof view.OffscreenCanvas === "function";

/** A painter for `view`, or null where the engine cannot draw off the window's thread. */
export function fullPainter(view: Window & typeof globalThis): FullPainter | null {
  if (!canPaintOffThread(view)) return null;
  const waiting = new Map<number, (drawn: Drawn) => void>();
  let worker: Worker | null = null;
  let last = 0;
  const settle = (id: number, drawn: Drawn) => {
    waiting.get(id)?.(drawn);
    waiting.delete(id);
  };
  const failAll = (reason: string) => {
    for (const id of [...waiting.keys()]) settle(id, { ok: false, reason });
  };
  const started = (): Worker => {
    if (worker) return worker;
    // Written as the bundler looks for it: only then is worker.ts built as a chunk of its own.
    const next = new Worker(new URL("./worker.ts", import.meta.url), { type: "module" });
    next.addEventListener("message", (event: MessageEvent<Answer>) => settle(event.data.id, event.data.drawn));
    next.addEventListener("error", (event) => failAll(event.message || "the worker failed"));
    worker = next;
    return next;
  };
  return {
    draw: (layers, size) =>
      new Promise<Drawn>((resolve) => {
        const id = ++last;
        waiting.set(id, resolve);
        // A worker that cannot be started is a reason, like one that cannot draw.
        const post = async () => started().postMessage({ id, layers, width: size.width, height: size.height });
        void post().catch((error: unknown) => settle(id, { ok: false, reason: reasonOf(error) }));
      }),
    stop: () => {
      worker?.terminate();
      worker = null;
      waiting.clear();
    },
  };
}

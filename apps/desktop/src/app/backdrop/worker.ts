// The backdrop's full-size picture, drawn off the window's thread: a bundled chunk loaded from
// the app itself (`default-src 'self'`). Drawing and encoding a picture of every device pixel of
// the window takes hundreds of milliseconds, which here stall nothing. Each message is
// `{ id, layers, width, height }`; the answer is `{ id, drawn }` (full.ts). An engine whose
// workers have no `OffscreenCanvas` answers with that as the reason.

import type { Layer } from "./gradients.ts";
import { paintBackdrop } from "./paint.ts";
import { dataUrl, reasonOf, type Drawn } from "./picture.ts";

type Request = { id: number; layers: readonly Layer[]; width: number; height: number };

async function draw({ layers, width, height }: Request): Promise<string> {
  if (typeof OffscreenCanvas !== "function") throw new Error("no OffscreenCanvas in a worker");
  const canvas = new OffscreenCanvas(width, height);
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("no 2D canvas in a worker");
  paintBackdrop(ctx, layers, width, height);
  return dataUrl(await canvas.convertToBlob({ type: "image/png" }));
}

self.onmessage = (event: MessageEvent<Request>) => {
  const { id } = event.data;
  const answer = (drawn: Drawn) => self.postMessage({ id, drawn });
  void draw(event.data).then(
    (url) => answer({ ok: true, url }),
    (error: unknown) => answer({ ok: false, reason: reasonOf(error) }),
  );
};

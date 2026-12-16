// A picture of the backdrop's layers (gradients.ts, paint.ts): its size, and the small one drawn
// on the window's own thread. The full-size one is drawn by a worker (full.ts).

import type { Layer } from "./gradients.ts";
import { paintBackdrop } from "./paint.ts";

/** The most pixels the small picture has; a larger window, which is nearly every window, gets this many, stretched. */
const SMALL_PIXELS = 640 * 360;

export type Size = Readonly<{ width: number; height: number }>;

/** A drawn picture as a `data:` URL, or why there is none. */
export type Drawn = Readonly<{ ok: true; url: string }> | Readonly<{ ok: false; reason: string }>;

export const reasonOf = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/**
 * The small picture's size for a box of CSS pixels at a device pixel ratio: the box's shape, at
 * most one pixel per CSS pixel or device pixel, and never more than `maxPixels`.
 */
export function imageSize(cssWidth: number, cssHeight: number, ratio: number, maxPixels = SMALL_PIXELS): Size {
  const width = cssWidth * Math.min(ratio, 1);
  const height = cssHeight * Math.min(ratio, 1);
  const fit = width * height > maxPixels ? Math.sqrt(maxPixels / (width * height)) : 1;
  return { width: Math.round(width * fit), height: Math.round(height * fit) };
}

/** The full picture's size: one pixel for each device pixel of the box, whatever the window and the screen are. */
export const fullSize = (cssWidth: number, cssHeight: number, ratio: number): Size => ({ width: Math.round(cssWidth * ratio), height: Math.round(cssHeight * ratio) });

/** A blob as a `data:` URL: the app's content security policy allows no `blob:` image. */
export const dataUrl = (blob: Blob): Promise<string> =>
  new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.addEventListener("load", () => resolve(String(reader.result)));
    reader.addEventListener("error", () => reject(reader.error ?? new Error("the image could not be read")));
    reader.readAsDataURL(blob);
  });

/** Resolves once the engine has decoded the picture, so the window never paints a frame with it still loading. */
export async function decoded(url: string): Promise<string> {
  const image = new Image();
  image.src = url;
  await image.decode();
  return url;
}

/** Draws the small picture on a canvas of the document: about 26 ms in WebKit, which does all of it on this thread. */
export function drawSmall(document: Document, layers: readonly Layer[], size: Size): Promise<Drawn> {
  const canvas = document.createElement("canvas");
  canvas.width = size.width;
  canvas.height = size.height;
  const ctx = canvas.getContext("2d");
  if (!ctx) return Promise.resolve({ ok: false, reason: "no 2D canvas" });
  // An async step, so a throw from the canvas while painting is a reason like any other.
  const painted = async () => paintBackdrop(ctx, layers, size.width, size.height);
  return painted()
    .then(() => new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/png")))
    .then((blob) => (blob ? dataUrl(blob) : Promise.reject(new Error("the canvas gave no image"))))
    .then(decoded)
    .finally(() => {
      // Emptied, so its pixels are not kept until collection.
      canvas.width = 0;
    })
    .then(
      (url) => ({ ok: true, url }),
      (error: unknown) => ({ ok: false, reason: reasonOf(error) }),
    );
}

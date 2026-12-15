// Cropping and drawing. The canvas is a minimal interface, so no DOM type is needed here.

/** A decoded strip: `frames` cells side by side, each `width / frames` wide and `height` tall. */
export interface Strip<Image = unknown> {
  image: Image;
  width: number;
  height: number;
  frames: number;
}

export interface Rect {
  sx: number;
  sy: number;
  sw: number;
  sh: number;
}

/** The part of the canvas that `draw` uses. A 2D canvas context satisfies it. */
export interface DrawTarget<Image = unknown> {
  imageSmoothingEnabled: boolean;
  clearRect(x: number, y: number, width: number, height: number): void;
  drawImage(image: Image, sx: number, sy: number, sw: number, sh: number, dx: number, dy: number, dw: number, dh: number): void;
}

/**
 * The source rectangle of `frame` in `strip`, in whole pixels (the cell width is floored). A frame
 * outside the strip is clamped to it, unlike Rust's `frame`, which reports an error.
 */
export function cropRect(strip: Pick<Strip, "width" | "height" | "frames">, frame: number): Rect {
  const frames = Number.isFinite(strip.frames) ? Math.max(1, Math.floor(strip.frames)) : 1;
  const sw = Math.floor(strip.width / frames);
  const wanted = Number.isFinite(frame) ? Math.floor(frame) : 0;
  const index = Math.min(Math.max(0, wanted), frames - 1);
  return { sx: index * sw, sy: 0, sw, sh: strip.height };
}

/**
 * Draws `frame` at the top left of the target, scaled by `scale` with nearest neighbour, after
 * clearing the rectangle it covers (so a transparent frame does not leave the last one behind).
 * Throws a RangeError unless `scale` is a finite number above zero. Smoothing is turned off before every draw, since a canvas resets it when it is resized.
 * Returns the size drawn.
 */
export function draw<Image>(
  ctx: DrawTarget<Image>,
  strip: Strip<Image>,
  frame: number,
  scale: number,
): { width: number; height: number } {
  if (!Number.isFinite(scale) || scale <= 0) throw new RangeError(`scale must be a finite number above 0, got ${scale}`);
  const { sx, sy, sw, sh } = cropRect(strip, frame);
  const width = sw * scale;
  const height = sh * scale;
  ctx.imageSmoothingEnabled = false;
  ctx.clearRect(0, 0, width, height);
  ctx.drawImage(strip.image, sx, sy, sw, sh, 0, 0, width, height);
  return { width, height };
}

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
  drawImage(image: Image, sx: number, sy: number, sw: number, sh: number, dx: number, dy: number, dw: number, dh: number): void;
}

/** The source rectangle of `frame` in `strip`. A frame outside the strip is clamped to it. */
export function cropRect(strip: Pick<Strip, "width" | "height" | "frames">, frame: number): Rect {
  const frames = Math.max(1, Math.floor(strip.frames));
  const sw = strip.width / frames;
  const index = Math.min(Math.max(0, Math.floor(frame)), frames - 1);
  return { sx: index * sw, sy: 0, sw, sh: strip.height };
}

/**
 * Draws `frame` at the top left of the target, scaled by `scale` with nearest neighbour.
 * Smoothing is turned off before every draw, since a canvas resets it when it is resized.
 * Returns the size drawn.
 */
export function draw<Image>(
  ctx: DrawTarget<Image>,
  strip: Strip<Image>,
  frame: number,
  scale: number,
): { width: number; height: number } {
  const { sx, sy, sw, sh } = cropRect(strip, frame);
  const width = sw * scale;
  const height = sh * scale;
  ctx.imageSmoothingEnabled = false;
  ctx.drawImage(strip.image, sx, sy, sw, sh, 0, 0, width, height);
  return { width, height };
}

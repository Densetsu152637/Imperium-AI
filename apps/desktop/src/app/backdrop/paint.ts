// Draws the backdrop's layers (gradients.ts) on a canvas as CSS draws them on a box of the same
// size: the same ellipses and gradient lines, the bottom layer first. The geometry is pure; only
// `paintBackdrop` touches the context it is handed.

import type { Layer, Rgba, Stop } from "./gradients.ts";

/** An ellipse in the box's pixels. */
export type Ellipse = Readonly<{ cx: number; cy: number; rx: number; ry: number }>;

/** A gradient line in the box's pixels, from its 0% point to its 100% point. */
export type Line = Readonly<{ x0: number; y0: number; x1: number; y1: number }>;

/** The ending ellipse of a radial layer (CSS Images: the `ellipse` shape with a size in percentages or `closest-side`). */
export function radialEllipse(layer: Extract<Layer, { kind: "radial" }>, width: number, height: number): Ellipse {
  const cx = layer.centre[0] * width;
  const cy = layer.centre[1] * height;
  return layer.size.kind === "fraction"
    ? { cx, cy, rx: layer.size.x * width, ry: layer.size.y * height }
    : { cx, cy, rx: Math.min(Math.abs(cx), Math.abs(width - cx)), ry: Math.min(Math.abs(cy), Math.abs(height - cy)) };
}

/**
 * The gradient line of a linear layer (CSS Images): through the centre at `degrees` clockwise
 * from "to top", as long as puts its ends level with the box's corners.
 */
export function linearLine(degrees: number, width: number, height: number): Line {
  const angle = (degrees * Math.PI) / 180;
  const dx = Math.sin(angle);
  const dy = -Math.cos(angle);
  const half = (Math.abs(width * dx) + Math.abs(height * dy)) / 2;
  return { x0: width / 2 - dx * half, y0: height / 2 - dy * half, x1: width / 2 + dx * half, y1: height / 2 + dy * half };
}

const cssColour = ([red, green, blue, alpha]: Rgba): string => `rgba(${red}, ${green}, ${blue}, ${alpha})`;

/** The part of a canvas context this file draws with. */
export type BackdropContext = Pick<CanvasRenderingContext2D, "save" | "restore" | "translate" | "scale" | "fillRect" | "createRadialGradient" | "createLinearGradient" | "fillStyle">;

function withStops(gradient: CanvasGradient, stops: readonly Stop[]): CanvasGradient {
  for (const stop of stops) gradient.addColorStop(stop.at, cssColour(stop.colour));
  return gradient;
}

function paintLayer(ctx: BackdropContext, layer: Layer, width: number, height: number): void {
  if (layer.kind === "linear") {
    const line = linearLine(layer.degrees, width, height);
    ctx.fillStyle = withStops(ctx.createLinearGradient(line.x0, line.y0, line.x1, line.y1), layer.stops);
    ctx.fillRect(0, 0, width, height);
    return;
  }
  const { cx, cy, rx, ry } = radialEllipse(layer, width, height);
  // An ellipse with no width or height has no gradient to draw: CSS paints its last stop, which is clear in every palette.
  if (rx <= 0 || ry <= 0) return;
  // A unit circle stretched to the ellipse: the canvas has circles only.
  ctx.save();
  ctx.translate(cx, cy);
  ctx.scale(rx, ry);
  ctx.fillStyle = withStops(ctx.createRadialGradient(0, 0, 0, 0, 0, 1), layer.stops);
  ctx.fillRect(-cx / rx, -cy / ry, width / rx, height / ry);
  ctx.restore();
}

/** Paints `layers` (the topmost first, as CSS lists them) over a clear canvas of `width` by `height` pixels. */
export function paintBackdrop(ctx: BackdropContext, layers: readonly Layer[], width: number, height: number): void {
  for (const layer of layers.toReversed()) paintLayer(ctx, layer, width, height);
}

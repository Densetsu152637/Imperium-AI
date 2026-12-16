// The backdrop's gradient stack as data: what a browser reports for `background-image:
// var(--backdrop)` (packages/ui styles/tokens), read into layers that paint.ts can draw once
// on a canvas. Pure: no browser. Only the forms the tokens use are read; anything else is
// refused, and the window then keeps painting the stylesheet's own gradients.

/** Red, green and blue from 0 to 255, and alpha from 0 to 1. */
export type Rgba = readonly [red: number, green: number, blue: number, alpha: number];

/** A colour stop: `at` is the fraction of the gradient line, 0 at its start. */
export type Stop = Readonly<{ at: number; colour: Rgba }>;

/** An ellipse's radii: fractions of the box's width and height, or the distances to its nearest sides. */
export type RadialSize = Readonly<{ kind: "fraction"; x: number; y: number }> | Readonly<{ kind: "closest-side" }>;

/** One layer of the stack. `centre` is a fraction of the box's width and height. */
export type Layer =
  | Readonly<{ kind: "radial"; size: RadialSize; centre: readonly [x: number, y: number]; stops: readonly Stop[] }>
  | Readonly<{ kind: "linear"; degrees: number; stops: readonly Stop[] }>;

/** The layers, the topmost first as CSS lists them, or why the text was not read. */
export type ParsedBackdrop = Readonly<{ ok: true; layers: readonly Layer[] }> | Readonly<{ ok: false; reason: string }>;

type Read<T> = Readonly<{ ok: true; value: T }> | Readonly<{ ok: false; reason: string }>;

const refused = (reason: string) => ({ ok: false, reason }) as const;

const NUMBER = String.raw`-?(?:\d+\.?\d*|\.\d+)`;
const COLOUR = new RegExp(String.raw`^rgba?\(\s*(${NUMBER})\s*,\s*(${NUMBER})\s*,\s*(${NUMBER})\s*(?:,\s*(${NUMBER})\s*)?\)`);
const STOP_AT = new RegExp(String.raw`^\s+(${NUMBER})%$`);
const RADIAL = new RegExp(String.raw`^(?:ellipse\s+)?(?:(closest-side)|(${NUMBER})%\s+(${NUMBER})%)\s+at\s+(${NUMBER})%\s+(${NUMBER})%$`);
const LINEAR = new RegExp(String.raw`^(${NUMBER})deg$`);
const GRADIENT = /^(radial|linear)-gradient\((.*)\)$/s;

/** Splits at the commas that are not inside brackets. */
export function splitTopLevel(text: string): string[] {
  const parts: string[] = [];
  let depth = 0;
  let start = 0;
  for (let index = 0; index < text.length; index++) {
    const char = text[index];
    if (char === "(") depth++;
    else if (char === ")") depth--;
    else if (char === "," && depth === 0) {
      parts.push(text.slice(start, index).trim());
      start = index + 1;
    }
  }
  return [...parts, text.slice(start).trim()];
}

function readStop(text: string): Read<Stop> {
  const colour = COLOUR.exec(text);
  const at = colour && STOP_AT.exec(text.slice(colour[0].length));
  if (!colour || !at) return refused(`not a colour and a percentage: ${text}`);
  return { ok: true, value: { at: Number(at[1]) / 100, colour: [Number(colour[1]), Number(colour[2]), Number(colour[3]), Number(colour[4] ?? 1)] } };
}

/**
 * CSS mixes colours with their alpha multiplied in, so a clear stop takes the colour of the
 * stop it fades to; a canvas mixes the plain channels, where `transparent` is clear black and
 * would darken the fade. Giving each clear stop its neighbour's colour makes the two agree.
 */
function tintClearStops(stops: readonly Stop[]): readonly Stop[] {
  const tint = (index: number): Rgba | undefined => (stops[index - 1]?.colour[3] ? stops[index - 1]?.colour : stops[index + 1]?.colour[3] ? stops[index + 1]?.colour : undefined);
  return stops.map((stop, index) => {
    const from = stop.colour[3] === 0 ? tint(index) : undefined;
    return from ? { at: stop.at, colour: [from[0], from[1], from[2], 0] } : stop;
  });
}

const sameHue = (a: Rgba, b: Rgba): boolean => a[0] === b[0] && a[1] === b[1] && a[2] === b[2];

/**
 * Whether a canvas would mix the stops as CSS does. Not when two visible neighbours differ in
 * both colour and alpha, and not when a clear stop sits between two colours: it can take only one.
 */
const mixesAsCss = (stops: readonly Stop[]): boolean =>
  stops.every((stop, index) => {
    const before = stops[index - 1];
    const next = stops[index + 1];
    if (stop.colour[3] === 0) return !before || !next || before.colour[3] === 0 || next.colour[3] === 0 || sameHue(before.colour, next.colour);
    return !next || next.colour[3] === 0 || stop.colour[3] === next.colour[3] || sameHue(stop.colour, next.colour);
  });

function readStops(texts: readonly string[]): Read<readonly Stop[]> {
  const stops: Stop[] = [];
  for (const text of texts) {
    const stop = readStop(text);
    if (!stop.ok) return stop;
    stops.push(stop.value);
  }
  if (stops.length < 2) return refused("fewer than two colour stops");
  if (stops.some((stop, index) => stop.at < 0 || stop.at > 1 || stop.at < (stops[index - 1]?.at ?? 0))) return refused("colour stops outside 0% to 100% or out of order");
  if (!mixesAsCss(stops)) return refused("neighbouring stops that a canvas would mix differently");
  return { ok: true, value: tintClearStops(stops) };
}

function readLayer(text: string): Read<Layer> {
  const gradient = GRADIENT.exec(text);
  if (!gradient) return refused(`not a radial or linear gradient: ${text}`);
  const [shape = "", ...stopTexts] = splitTopLevel(gradient[2] ?? "");
  const stops = readStops(stopTexts);
  if (!stops.ok) return stops;
  if (gradient[1] === "linear") {
    const line = LINEAR.exec(shape);
    return line ? { ok: true, value: { kind: "linear", degrees: Number(line[1]), stops: stops.value } } : refused(`not an angle in degrees: ${shape}`);
  }
  const ellipse = RADIAL.exec(shape);
  if (!ellipse) return refused(`not an ellipse sized and placed in percentages: ${shape}`);
  const size: RadialSize = ellipse[1] ? { kind: "closest-side" } : { kind: "fraction", x: Number(ellipse[2]) / 100, y: Number(ellipse[3]) / 100 };
  return { ok: true, value: { kind: "radial", size, centre: [Number(ellipse[4]) / 100, Number(ellipse[5]) / 100], stops: stops.value } };
}

/** Reads a computed `background-image` that is a list of gradients. `none`, an image or an unknown form is refused. */
export function parseBackdrop(computed: string): ParsedBackdrop {
  const layers: Layer[] = [];
  for (const text of splitTopLevel(computed.trim())) {
    const layer = readLayer(text);
    if (!layer.ok) return layer;
    layers.push(layer.value);
  }
  return { ok: true, layers };
}

/** Whether the stack hides what is under it: one layer with no see-through stop fills the box. Native glass thins the ground, and then none does. */
export const isOpaque = (layers: readonly Layer[]): boolean => layers.some((layer) => layer.stops.every((stop) => stop.colour[3] === 1));

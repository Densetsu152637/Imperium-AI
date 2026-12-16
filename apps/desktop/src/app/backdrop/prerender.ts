// The backdrop as one picture. The stylesheet paints `.app` with a stack of gradients
// (`--backdrop`), and WebKit draws every layer again on the processor whenever a translucent
// pane scrolls over it. This draws the same stack once on a canvas and gives `.app` the result
// as a single `background-image`, which costs a copy to repaint.
//
// The stylesheet's gradients stay the rule, and the picture is an inline style over it:
// - the gradients show until the first picture is ready, wherever the stack cannot be read
//   (gradients.ts), and with a flat backdrop (reduced transparency, forced colours);
// - when the stack itself changes (theme, palette, the window's transparency) the picture is
//   dropped at once, so the gradients show the new look while the next picture is drawn;
// - when only the window's size changes the picture stays, stretched, until the size settles.
// The picture is a `data:` URL: the app's content security policy allows no `blob:` image.
//
// The backdrop is smooth, so the picture is small (`MAX_PIXELS`) and stretched over the window:
// WebKit draws, encodes and decodes it on the main thread, which at the window's own size
// stalled it for 110 ms (1440 by 900) to 265 ms (2560 by 1440), and at this size takes about
// 26 ms. Stretched it is as near the gradients as a full-size picture is (e2e/backdrop.spec.ts
// measures it), and a new picture goes in over the old one, so no frame is without a backdrop.

import { parseBackdrop } from "./gradients.ts";
import { paintBackdrop } from "./paint.ts";

/** How long the stack and the window's size must be still before a picture is drawn. */
const SETTLE_MS = 150;
/** The most pixels a picture has; a larger window, which is nearly every window, gets this many, stretched. */
const MAX_PIXELS = 640 * 360;
/** How many frames a new picture is painted over the old backdrop before it is painted alone. */
const SWAP_FRAMES = 2;
/** The name of the `performance.measure` entry each picture leaves: how long it took to draw, encode and decode. */
export const PICTURE_MEASURE = "backdrop-picture";

/** What a picture is drawn from: the computed gradient stack and the picture's size in device pixels. */
type Wanted = Readonly<{ source: string; width: number; height: number }>;

type Drawn = Readonly<{ ok: true; url: string }> | Readonly<{ ok: false; reason: string }>;

const same = (a: Wanted | null, b: Wanted | null): boolean => a?.source === b?.source && a?.width === b?.width && a?.height === b?.height;

/**
 * A picture's size for a box of CSS pixels at a device pixel ratio: one image pixel per device
 * pixel where a CSS pixel is one or fewer, else one per CSS pixel, and never more than `maxPixels`.
 */
export function imageSize(cssWidth: number, cssHeight: number, ratio: number, maxPixels = MAX_PIXELS): { width: number; height: number } {
  const width = cssWidth * Math.min(ratio, 1);
  const height = cssHeight * Math.min(ratio, 1);
  const fit = width * height > maxPixels ? Math.sqrt(maxPixels / (width * height)) : 1;
  return { width: Math.round(width * fit), height: Math.round(height * fit) };
}

const reasonOf = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** The canvas as a PNG `data:` URL, decoded before it is used. */
async function encode(canvas: HTMLCanvasElement): Promise<string> {
  const blob = await new Promise<Blob | null>((resolve) => canvas.toBlob(resolve, "image/png"));
  if (!blob) throw new Error("the canvas gave no image");
  const url = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.addEventListener("load", () => resolve(String(reader.result)));
    reader.addEventListener("error", () => reject(reader.error ?? new Error("the image could not be read")));
    reader.readAsDataURL(blob);
  });
  // Decoded here, so the window never paints a frame with the picture still loading.
  const image = new Image();
  image.src = url;
  await image.decode();
  return url;
}

/** Draws the stack at the wanted size. A stack that cannot be read, or a canvas that cannot be had, is a reason, not a throw. */
function draw(document: Document, wanted: Wanted): Promise<Drawn> {
  const parsed = parseBackdrop(wanted.source);
  if (!parsed.ok) return Promise.resolve(parsed);
  const canvas = document.createElement("canvas");
  canvas.width = wanted.width;
  canvas.height = wanted.height;
  const ctx = canvas.getContext("2d");
  if (!ctx) return Promise.resolve({ ok: false, reason: "no 2D canvas" });
  // An async step, so a throw from the canvas while painting is a reason like any other.
  const painted = async () => paintBackdrop(ctx, parsed.layers, wanted.width, wanted.height);
  return painted()
    .then(() => encode(canvas))
    .finally(() => {
      // Emptied, so its pixels are not kept until collection.
      canvas.width = 0;
    })
    .then(
      (url) => ({ ok: true, url }),
      (error: unknown) => ({ ok: false, reason: reasonOf(error) }),
    );
}

/**
 * Keeps `app` painted with a picture of its backdrop, following the theme, the palettes, the
 * transparency settings and the window's size. `data-backdrop="image"` is on `app` while a
 * picture is what it paints. Returns what stops it and gives `app` back to the stylesheet.
 */
export function watchBackdrop(app: HTMLElement, settleMs = SETTLE_MS): () => void {
  const document = app.ownerDocument;
  const view = document.defaultView;
  if (!view) return () => undefined;

  // Resolves `--backdrop` as the stylesheet would paint it; never drawn itself.
  const probe = document.createElement("div");
  probe.hidden = true;
  probe.style.display = "none";
  probe.style.backgroundImage = "var(--backdrop)";
  document.body.append(probe);

  let shown: Wanted | null = null; // what the picture on `app` was drawn from
  let picture: string | null = null; // the picture `app` paints alone, once its swap has settled
  let pending: Wanted | null = null; // what the next picture is being drawn from
  let refused: Wanted | null = null; // what could not be drawn: not tried again until the look or the size changes
  let timer = 0;
  let frame = 0;
  let swap = 0;
  let run = 0;

  const wanted = (): Wanted => {
    const box = app.getBoundingClientRect();
    return { source: view.getComputedStyle(probe).backgroundImage, ...imageSize(box.width, box.height, view.devicePixelRatio) };
  };
  const drop = () => {
    view.cancelAnimationFrame(swap);
    app.style.removeProperty("background-image");
    app.removeAttribute("data-backdrop");
    shown = null;
    picture = null;
  };
  const cancel = () => {
    view.clearTimeout(timer);
    pending = null;
    run++;
  };
  // The new picture goes over what is painted now (the old picture, else the gradients) for a
  // few frames, so no frame is without a backdrop while the engine loads it; then it is alone.
  const show = (url: string) => {
    app.style.setProperty("background-image", `url("${url}"), ${picture ? `url("${picture}")` : "var(--backdrop)"}`);
    let frames = SWAP_FRAMES;
    const settle = () => {
      if (--frames > 0) {
        swap = view.requestAnimationFrame(settle);
        return;
      }
      swap = 0;
      picture = url;
      app.style.setProperty("background-image", `url("${url}")`);
      app.setAttribute("data-backdrop", "image");
    };
    swap = view.requestAnimationFrame(settle);
  };
  const render = async (from: Wanted, mine: number) => {
    const started = view.performance.now();
    const drawn = await draw(document, from);
    if (mine !== run) return; // the look or the size moved on while this was drawn
    pending = null;
    if (!drawn.ok) {
      refused = from;
      return;
    }
    view.performance.measure(PICTURE_MEASURE, { start: started, detail: { width: from.width, height: from.height, bytes: drawn.url.length } });
    view.cancelAnimationFrame(swap);
    show(drawn.url);
    shown = from;
  };
  const check = () => {
    frame = 0;
    const want = wanted();
    if (shown && want.source !== shown.source) drop();
    if (same(want, shown) || want.source === "none" || same(want, refused) || want.width < 1 || want.height < 1) return cancel();
    if (same(want, pending)) return;
    cancel();
    pending = want;
    const mine = run;
    timer = view.setTimeout(() => void render(want, mine), settleMs);
  };
  const queue = () => {
    frame ||= view.requestAnimationFrame(check);
  };

  // The theme, the palettes and the transparency settings are all attributes or inline custom properties of the root.
  const attributes = new view.MutationObserver(queue);
  attributes.observe(document.documentElement, { attributes: true });
  const size = new view.ResizeObserver(queue);
  size.observe(app);
  const forced = view.matchMedia("(forced-colors: active)");
  forced.addEventListener("change", queue);
  // A move to a screen of another density changes the pixel ratio without changing the box.
  view.addEventListener("resize", queue);
  queue();

  return () => {
    attributes.disconnect();
    size.disconnect();
    forced.removeEventListener("change", queue);
    view.removeEventListener("resize", queue);
    view.cancelAnimationFrame(frame);
    cancel();
    drop();
    probe.remove();
  };
}

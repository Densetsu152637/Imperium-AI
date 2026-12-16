// The backdrop as one picture. The stylesheet paints `.app` with a stack of gradients
// (`--backdrop`), and WebKit draws every layer again on the processor whenever a translucent
// pane over it repaints. This draws the same stack once and gives `.app` the result as a single
// `background-image`, which costs a copy to repaint.
//
// Two pictures are drawn of each look and size:
// - a small one (picture.ts), on the window's own thread, stretched over the window. WebKit
//   draws, encodes and decodes on that thread, and the small one takes about 26 ms where a
//   picture of the window's own size stalled it for 110 to 265 ms;
// - then one with a pixel for every device pixel of the window, whatever its size and the
//   screen's density, drawn by a worker (full.ts) and swapped in when it is ready. An engine
//   that cannot draw in a worker keeps the small one.
//
// The stylesheet's gradients stay the rule, and a picture is an inline style over it:
// - the gradients show until the first picture is ready, wherever the stack cannot be read
//   (gradients.ts), and with a flat backdrop (reduced transparency, forced colours);
// - when the stack itself changes (theme, palette, the window's transparency) the picture is
//   dropped at once, so the gradients show the new look while the next picture is drawn;
// - when only the window's size changes the picture stays, stretched, until the size settles.
// A picture is a `data:` URL: the app's content security policy allows no `blob:` image.

import { fullPainter } from "./full.ts";
import { isOpaque, parseBackdrop } from "./gradients.ts";
import { decoded, drawSmall, fullSize, imageSize, reasonOf, type Drawn, type Size } from "./picture.ts";
import { swapper } from "./swap.ts";

/** How long the stack and the window's size must be still before a picture is drawn. */
const SETTLE_MS = 150;
/** The `performance.measure` entries the last small and full pictures left: how long each took, and its size. */
export const PICTURE_MEASURE = { small: "backdrop-picture", full: "backdrop-picture-full" } as const;

/** What the pictures are drawn from: the computed gradient stack, and the two sizes for the window as it is. */
type Wanted = Readonly<{ source: string; small: Size; full: Size }>;

const key = (source: string, size: Size): string => `${size.width}x${size.height} ${source}`;

/** Leaves a measure for whoever profiles the window; an engine that cannot is no reason to lose the picture. */
const note = (view: Window, name: string, start: number, size: Size, url: string): void =>
  void (async () => {
    view.performance.clearMeasures(name);
    view.performance.measure(name, { start, detail: { ...size, bytes: url.length } });
  })().catch(() => undefined);

/**
 * Draws and shows the pictures for what is wanted, the small one and then the full one, and
 * forgets work the window has moved on from. `follow(null)` is a backdrop with no picture.
 */
function pictureStages(app: HTMLElement, view: Window & typeof globalThis, settleMs: number) {
  const painter = fullPainter(view);
  const pictures = swapper(app, view);
  // Each is a key of a look and a size: what is painted, what is being drawn, and what could
  // not be drawn (not tried again until the look or the size changes).
  const small = { shown: null as string | null, pending: null as string | null, refused: null as string | null, run: 0 };
  const full = { shown: null as string | null, pending: null as string | null, refused: null as string | null, run: 0 };
  let source: string | null = null; // the stack the painted picture was drawn from
  let timer = 0;

  const cancelFull = () => {
    full.pending = null;
    full.run++;
  };
  const cancelSmall = () => {
    view.clearTimeout(timer);
    small.pending = null;
    small.run++;
  };
  const cancel = () => {
    cancelSmall();
    cancelFull();
  };
  const drawFull = async (want: Wanted) => {
    const parsed = parseBackdrop(want.source);
    if (!painter || !parsed.ok) return;
    const mine = ++full.run;
    const started = view.performance.now();
    full.pending = key(want.source, want.full);
    const drawn: Drawn = await painter.draw(parsed.layers, want.full).then((answer) => (answer.ok ? decoded(answer.url).then(() => answer, (error: unknown) => ({ ok: false, reason: reasonOf(error) })) : answer));
    if (mine !== full.run) return; // the look or the size moved on while this was drawn
    full.pending = null;
    if (!drawn.ok) {
      full.refused = key(want.source, want.full);
      return;
    }
    pictures.show(drawn.url, "full", isOpaque(parsed.layers));
    full.shown = key(want.source, want.full);
    note(view, PICTURE_MEASURE.full, started, want.full, drawn.url);
  };
  const wantFull = (want: Wanted) => {
    const wanted = key(want.source, want.full);
    if (wanted !== full.shown && wanted !== full.pending && wanted !== full.refused) void drawFull(want);
  };
  const drawFirst = async (want: Wanted, mine: number) => {
    const parsed = parseBackdrop(want.source);
    const started = view.performance.now();
    const drawn: Drawn = parsed.ok ? await drawSmall(app.ownerDocument, parsed.layers, want.small) : parsed;
    if (mine !== small.run) return;
    small.pending = null;
    if (!drawn.ok || !parsed.ok) {
      small.refused = key(want.source, want.small);
      return;
    }
    pictures.show(drawn.url, "small", isOpaque(parsed.layers));
    [source, small.shown, full.shown] = [want.source, key(want.source, want.small), null];
    note(view, PICTURE_MEASURE.small, started, want.small, drawn.url);
    wantFull(want);
  };
  const forget = () => {
    pictures.drop();
    [source, small.shown, full.shown] = [null, null, null];
  };
  return {
    follow: (want: Wanted | null) => {
      if (source !== null && want?.source !== source) forget();
      if (!want) return cancel();
      const wanted = key(want.source, want.small);
      // The small picture of this look and size is up: only the full one may be owed (a screen of another density).
      if (wanted === small.shown) {
        cancelSmall();
        return wantFull(want);
      }
      if (wanted === small.refused) return cancel();
      if (wanted === small.pending) return;
      cancel();
      small.pending = wanted;
      const mine = small.run;
      timer = view.setTimeout(() => void drawFirst(want, mine), settleMs);
    },
    stop: () => {
      cancel();
      forget();
      painter?.stop();
    },
  };
}

/**
 * Keeps `app` painted with a picture of its backdrop, following the theme, the palettes, the
 * transparency settings, the window's size and the screen's density. `data-backdrop` on `app`
 * is `small` or `full` while a picture alone is what it paints. Returns what stops it and
 * gives `app` back to the stylesheet.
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

  const stages = pictureStages(app, view, settleMs);
  let frame = 0;
  let unwatchRatio = () => undefined as void;

  const check = () => {
    frame = 0;
    const box = app.getBoundingClientRect();
    const source = view.getComputedStyle(probe).backgroundImage;
    const small = imageSize(box.width, box.height, view.devicePixelRatio);
    stages.follow(source === "none" || small.width < 1 || small.height < 1 ? null : { source, small, full: fullSize(box.width, box.height, view.devicePixelRatio) });
  };
  const queue = () => {
    frame ||= view.requestAnimationFrame(check);
  };
  // A move to a screen of another density changes the full picture's size without changing the
  // box. The query names one ratio, so it is asked again after each change.
  const watchRatio = () => {
    const query = view.matchMedia(`(resolution: ${view.devicePixelRatio}dppx)`);
    const changed = () => {
      unwatchRatio();
      watchRatio();
      queue();
    };
    query.addEventListener("change", changed);
    unwatchRatio = () => query.removeEventListener("change", changed);
  };

  // The theme, the palettes and the transparency settings are all attributes or inline custom properties of the root.
  const attributes = new view.MutationObserver(queue);
  attributes.observe(document.documentElement, { attributes: true });
  const size = new view.ResizeObserver(queue);
  size.observe(app);
  const forced = view.matchMedia("(forced-colors: active)");
  forced.addEventListener("change", queue);
  view.addEventListener("resize", queue);
  watchRatio();
  queue();

  return () => {
    attributes.disconnect();
    size.disconnect();
    forced.removeEventListener("change", queue);
    view.removeEventListener("resize", queue);
    unwatchRatio();
    view.cancelAnimationFrame(frame);
    stages.stop();
    probe.remove();
  };
}

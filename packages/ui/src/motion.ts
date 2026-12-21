// Motion started from script (docs/22, Motion). The one helper is `viewTransition`: a change of
// view (another session, a dialog's page, a tab, a dialog or sheet going away)
// cross-fades through the View Transitions API instead of cutting. It is for swaps that keep their
// layout: where content moves (a folded panel, a reordered list) the two pictures would show it
// twice, so those use an animation of their own. The browser animates two
// pictures of the page, so only opacity moves: no layout property is animated, nothing stays
// mounted to animate out, and the new view is live and takes input from its first frame.

import { flushSync } from "react-dom";

/** What `startViewTransition` gives back, as far as this file reads it. */
type Started = { ready?: PromiseLike<unknown> } | undefined;
type TransitionDocument = Document & { startViewTransition?: (update: () => void) => Started };

/**
 * A transition that a newer one overtakes is skipped, and its `ready` promise rejects with an
 * AbortError: expected, and not worth an unhandled rejection in the console. Only `ready` is
 * quieted, so an `update` that throws is still reported through the transition's other promises.
 */
const quietWhenSkipped = (started: Started): void => {
  started?.ready?.then(undefined, () => undefined);
};

/** Whether motion is reduced: the app's setting (the root's `reduce-motion` class) or the operating system's preference. */
export function motionReduced(): boolean {
  if (typeof document === "undefined") return true;
  return document.documentElement.classList.contains("reduce-motion") || (typeof matchMedia === "function" && matchMedia("(prefers-reduced-motion: reduce)").matches);
}

/** Whether `viewTransition` will animate: the web view knows the API, the page is showing and motion is not reduced. */
export function canTransition(): boolean {
  return typeof document !== "undefined" && typeof (document as TransitionDocument).startViewTransition === "function" && document.visibilityState === "visible" && !motionReduced();
}

/**
 * Runs `update` (state setters) as a view transition: the old view fades into the new one over
 * `--dur-base` (styles/base.css). Where the API is missing, the page is hidden or motion is
 * reduced, `update` runs at once and the view simply changes. `update` must be synchronous.
 */
export function viewTransition(update: () => void): void {
  if (!canTransition()) {
    update();
    return;
  }
  quietWhenSkipped((document as TransitionDocument).startViewTransition?.(() => flushSync(update)));
}

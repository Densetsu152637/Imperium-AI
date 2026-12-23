// Following a transcript as an agent writes. While following, new output keeps
// the view at the bottom; any scroll up stops following and leaves the reader's place alone until
// they jump back or scroll to the bottom again. The rules live here as pure functions so they are
// tested without a DOM; `useFollowScroll` wires them to the conversation element.

/** How close to the bottom (in CSS pixels) still counts as at the bottom. */
export const FOLLOW_THRESHOLD = 32;

/** The scroll position of a scrolling element. */
export type ScrollMetrics = { scrollTop: number; scrollHeight: number; clientHeight: number };

/** Pixels between the bottom of the view and the end of the content (never negative). */
export function distanceFromBottom(metrics: ScrollMetrics): number {
  return Math.max(0, metrics.scrollHeight - metrics.clientHeight - metrics.scrollTop);
}

/** Whether the view is at the bottom, within `threshold` pixels. */
export function atBottom(metrics: ScrollMetrics, threshold = FOLLOW_THRESHOLD): boolean {
  return distanceFromBottom(metrics) <= threshold;
}

/** Keys that scroll a page up (Shift+Space included). */
const UP_KEYS = new Set(["ArrowUp", "PageUp", "Home"]);

/** Whether a key press scrolls the view up. */
export function keyScrollsUp(key: string, shiftKey = false): boolean {
  return UP_KEYS.has(key) || (shiftKey && key === " ");
}

/** Whether a wheel turn scrolls the view up. */
export function wheelScrollsUp(deltaY: number): boolean {
  return deltaY < 0;
}

/** Whether a touch drag scrolls the view up: the finger moving down the screen. */
export function touchScrollsUp(startY: number, currentY: number, slop = 2): boolean {
  return currentY - startY > slop;
}

/**
 * Whether following: `leftAt` is the transcript's item count when following stopped (null while
 * following), and `fresh` is set once new output arrives after that.
 */
export type FollowState = { following: boolean; leftAt: number | null; fresh: boolean };

export const FOLLOWING: FollowState = { following: true, leftAt: null, fresh: false };

export type FollowEvent =
  /** The reader scrolled up (wheel, key, touch, or dragging the scroll bar): stop following now. */
  | { type: "up"; count: number }
  /**
   * The view scrolled: coming back to the bottom resumes following, moving up stops it. `previous` is
   * the position before this one; `held` says the reader is holding the scroll bar.
   */
  | {
      type: "scrolled";
      metrics: ScrollMetrics;
      previous: ScrollMetrics;
      count: number;
      held?: boolean;
      threshold?: number;
    }
  /** The transcript gained output (an entry or streamed text). */
  | { type: "output" }
  /** Jump to latest, a sent message, or another transcript: follow again. */
  | { type: "resume" };

function leave(state: FollowState, count: number): FollowState {
  return state.following ? { following: false, leftAt: count, fresh: false } : state;
}

/**
 * Whether a scroll that ended near the bottom means the reader came back to it: the view moved down
 * and got closer to the end, or it sits at the very end. Content that grows above the view moves the
 * position down without bringing the end closer. A view that moved up is on its way out: browsers
 * scroll in steps, and the first ones are still within the threshold.
 */
function cameBack(metrics: ScrollMetrics, previous: ScrollMetrics): boolean {
  const distance = distanceFromBottom(metrics);
  if (metrics.scrollTop === previous.scrollTop) return false;
  // Half a pixel of give: browsers round the position they move along with content above.
  return distance < 1 || (metrics.scrollTop > previous.scrollTop && distanceFromBottom(previous) - distance > 0.5);
}

/** Whether the reader, holding the scroll bar, moved the view up and off the very end, however little. */
const draggedUp = (metrics: ScrollMetrics, previous: ScrollMetrics): boolean =>
  metrics.scrollTop < previous.scrollTop && distanceFromBottom(metrics) >= 1;

/** The next follow state after an event. */
export function nextFollow(state: FollowState, event: FollowEvent): FollowState {
  switch (event.type) {
    case "up":
      return leave(state, event.count);
    case "scrolled":
      if (event.held && draggedUp(event.metrics, event.previous)) return leave(state, event.count);
      if (atBottom(event.metrics, event.threshold)) {
        return !state.following && cameBack(event.metrics, event.previous) ? FOLLOWING : state;
      }
      // A view that moved up without reaching the bottom was scrolled by the reader (or to a
      // search hit); growth while following never moves it up, since it is pinned to the end.
      return event.metrics.scrollTop < event.previous.scrollTop - 1 ? leave(state, event.count) : state;
    case "output":
      return state.following || state.fresh ? state : { ...state, fresh: true };
    case "resume":
      return state.following ? state : FOLLOWING;
  }
}

/** Transcript items added since following stopped. */
export function unseenCount(state: FollowState, count: number): number {
  return state.leftAt === null ? 0 : Math.max(0, count - state.leftAt);
}

/** The Jump to latest button's accessible name. */
export function jumpLabel(unseen: number, fresh: boolean): string {
  if (unseen > 0) return `Jump to latest (${unseen} new)`;
  return fresh ? "Jump to latest (new output)" : "Jump to latest";
}

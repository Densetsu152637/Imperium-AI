// A scrolling region the keyboard can reach (WCAG 2.1.1; axe `scrollable-region-focusable`): a
// panel body whose content does not fit becomes a Tab stop, named by its panel's heading, so the
// arrow keys and Page Up/Down scroll what is clipped. A body that fits stays out of the Tab order,
// so the panels do not add a stop each for nothing.

import { useEffect, useState, type RefObject } from "react";

/** The box sizes the decision reads. */
export type ScrollBox = Pick<HTMLElement, "scrollHeight" | "clientHeight" | "scrollWidth" | "clientWidth">;

/** Whether `box` clips content it could scroll to (one pixel of rounding is not overflow). */
export const overflows = (box: ScrollBox): boolean => box.scrollHeight - box.clientHeight > 1 || box.scrollWidth - box.clientWidth > 1;

/** The attributes a scroll region carries while it is a Tab stop: focusable and named by `labelledBy`. */
export const scrollStopProps = (stop: boolean, labelledBy: string) =>
  stop ? { tabIndex: 0, role: "group", "aria-labelledby": labelledBy } : {};

/**
 * Whether the element at `ref` clips content, kept current as it or its content changes size
 * (a resize, a fold, rows arriving). `active` false (a folded panel) reads false.
 */
export function useScrollStop(ref: RefObject<HTMLElement | null>, active = true): boolean {
  const [stop, setStop] = useState(false);
  useEffect(() => {
    const element = ref.current;
    if (!element || !active) {
      setStop(false);
      return;
    }
    const update = () => setStop(overflows(element));
    update();
    const sizes = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(update);
    sizes?.observe(element);
    const watchChildren = () => {
      for (const child of Array.from(element.children)) sizes?.observe(child);
    };
    watchChildren();
    const content =
      typeof MutationObserver === "undefined"
        ? null
        : new MutationObserver(() => {
            watchChildren();
            update();
          });
    content?.observe(element, { childList: true, subtree: true, characterData: true });
    return () => {
      sizes?.disconnect();
      content?.disconnect();
    };
  }, [ref, active]);
  return stop;
}

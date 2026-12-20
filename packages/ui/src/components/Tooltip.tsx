// A tooltip for one element (usually an icon button). It appears after the pointer rests on the element
// for 400 ms, and at once when the element takes keyboard focus; it goes on leaving, on a press and on
// Escape (which does not stop the key, so an open dialog still sees it). A scroll anywhere (a
// preview keeping its source in step, a lazy image settling) moves it with its element, and hides it
// only once the element has left the window or been scrolled out of a panel or pane that clips it,
// so a scroll the user did not make cannot take it away and a hidden element keeps no tooltip. It is `role="tooltip"`, linked
// with aria-describedby while it shows, and positioned by shared/floating.ts. Hovering the tooltip
// itself keeps it open. The element is the only child: the wrapper adds no box to the layout.

import { cloneElement, useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type ReactElement, type ReactNode } from "react";
import { createPortal } from "react-dom";

import { anchorVisible, placeTooltip, type Clip } from "../floating.ts";

/** The boxes of the ancestors that clip `element` (overflow other than visible), nearest first. */
function clippingAncestors(element: Element): Clip[] {
  const clips: Clip[] = [];
  for (let parent = element.parentElement; parent && parent !== document.body; parent = parent.parentElement) {
    const style = getComputedStyle(parent);
    if (/auto|scroll|hidden|clip/.test(`${style.overflowX} ${style.overflowY}`)) clips.push(parent.getBoundingClientRect());
  }
  return clips;
}

/** How long the pointer rests on an element before its tooltip shows. */
const HOVER_DELAY_MS = 400;
/** The grace period for moving from the element onto its tooltip. */
const LEAVE_DELAY_MS = 120;

export function Tooltip({
  text,
  describe = true,
  tapToShow = false,
  children,
}: {
  text: ReactNode;
  /** Link the tooltip to the element with aria-describedby. Off when the text only repeats the element's accessible name. */
  describe?: boolean;
  /**
   * A tap with a finger shows it (and a tap anywhere else hides it): for static text such as a
   * badge, which a touch screen otherwise has no way to reach. Off for controls, where a tap acts.
   */
  tapToShow?: boolean;
  /** The one element the tooltip is for. */
  children: ReactElement<{ "aria-describedby"?: string }>;
}) {
  const id = useId();
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState<{ left: number; top: number } | null>(null);
  const anchor = useRef<HTMLSpanElement>(null);
  const bubble = useRef<HTMLDivElement>(null);
  const timer = useRef<number>(0);

  const clear = () => window.clearTimeout(timer.current);
  const hide = useCallback(() => {
    window.clearTimeout(timer.current);
    setOpen(false);
    setPosition(null);
  }, []);
  const showAfter = (ms: number) => {
    clear();
    timer.current = window.setTimeout(() => setOpen(true), ms);
  };
  const hideAfter = (ms: number) => {
    clear();
    timer.current = window.setTimeout(hide, ms);
  };

  useEffect(() => clear, []);

  /** Places the tooltip by its element; false when the element is out of the window (nothing to point at). */
  const place = useCallback((): boolean => {
    const target = anchor.current?.firstElementChild;
    const box = bubble.current;
    if (!target || !box) return true;
    const rect = target.getBoundingClientRect();
    const viewport = { width: window.innerWidth, height: window.innerHeight };
    if (!anchorVisible(rect, clippingAncestors(target), viewport)) return false;
    const placed = placeTooltip(rect, box.getBoundingClientRect(), viewport);
    setPosition((current) => (current && current.left === placed.left && current.top === placed.top ? current : { left: placed.left, top: placed.top }));
    return true;
  }, []);

  // Measure the tooltip once it is in the document, then place it; until then it is invisible.
  useLayoutEffect(() => {
    if (open) place();
  }, [open, text, place]);

  useEffect(() => {
    if (!open) return;
    const onKey = (event: KeyboardEvent) => event.key === "Escape" && hide();
    document.addEventListener("keydown", onKey, true);
    // A scroll moves the tooltip with its element; it goes once the element has scrolled out of the window.
    const onScroll = () => !place() && hide();
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", hide);
    // A tap elsewhere hides a tooltip a tap showed.
    const onOutside = (event: PointerEvent) => !anchor.current?.contains(event.target as Node) && hide();
    if (tapToShow) document.addEventListener("pointerdown", onOutside, true);
    return () => {
      document.removeEventListener("pointerdown", onOutside, true);
      document.removeEventListener("keydown", onKey, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", hide);
    };
  }, [open, hide, place, tapToShow]);

  const described = open && describe ? [children.props["aria-describedby"], id].filter(Boolean).join(" ") : children.props["aria-describedby"];

  return (
    <>
      <span
        ref={anchor}
        className="tooltip-anchor"
        onPointerEnter={(event) => event.pointerType !== "touch" && showAfter(HOVER_DELAY_MS)}
        onPointerLeave={() => hideAfter(LEAVE_DELAY_MS)}
        onPointerDown={(event) => (tapToShow && event.pointerType === "touch" ? (clear(), setOpen(!open)) : hide())}
        // Focus from the keyboard shows it at once; focus from a click does not.
        onFocus={(event) => event.target instanceof Element && event.target.matches(":focus-visible") && (clear(), setOpen(true))}
        onBlur={hide}
      >
        {cloneElement(children, { "aria-describedby": described })}
      </span>
      {open &&
        createPortal(
          <div
            ref={bubble}
            id={id}
            role="tooltip"
            className="tooltip"
            style={position ? { left: position.left, top: position.top } : { left: 0, top: 0, visibility: "hidden" }}
            onPointerEnter={clear}
            onPointerLeave={() => hideAfter(LEAVE_DELAY_MS)}
          >
            {text}
          </div>,
          document.body,
        )}
    </>
  );
}

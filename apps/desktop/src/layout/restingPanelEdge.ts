import { useEffect, type RefObject } from "react";

import { wholePanelEdge } from "./wholePanelEdge.ts";

type Span = { top: number; bottom: number };
const TRIM = "--panel-rest-trim";
const CONTROL = "button, input, textarea, select, a[href], [role='switch']";

/** Rectangles beyond an intermediate clip (for example a folded empty-state item) do not draw. */
function drawsInBody(rect: DOMRect, start: Element | null, body: HTMLElement): boolean {
  if (rect.width < 2 || rect.height < 2) return false;
  for (let clip = start; clip && clip !== body; clip = clip.parentElement) {
    const style = getComputedStyle(clip);
    if (style.overflowX === "visible" && style.overflowY === "visible") continue;
    const box = clip.getBoundingClientRect();
    const left = box.left + clip.clientLeft;
    const top = box.top + clip.clientTop;
    if (style.overflowX !== "visible" && (rect.right <= left || rect.left >= left + clip.clientWidth)) return false;
    if (style.overflowY !== "visible" && (rect.bottom <= top || rect.top >= top + clip.clientHeight)) return false;
  }
  return true;
}

function contentSpans(body: HTMLElement, bottom: number): Span[] {
  const spans: Span[] = [];
  const shown = (element: Element) =>
    !element.closest(".visually-hidden, [hidden]") && getComputedStyle(element).visibility !== "hidden";
  const record = (rect: DOMRect, clip: Element | null) => {
    if (rect.top < bottom && drawsInBody(rect, clip, body)) spans.push(rect);
  };

  for (const element of body.querySelectorAll("*")) {
    const rect = element.getBoundingClientRect();
    if (rect.top >= bottom || rect.height < 2 || !shown(element)) continue;
    const style = getComputedStyle(element);
    const edged = style.borderTopStyle !== "none" && Number.parseFloat(style.borderTopWidth) > 0 &&
      style.borderTopColor !== "rgba(0, 0, 0, 0)";
    // A notice is flowing text inside a decorative border. Its lines and any action still
    // count individually, even when the notice itself is taller than the visible body.
    if (element.matches(CONTROL) || (edged && !element.matches(".notice-box"))) record(rect, element.parentElement);
  }

  const walker = document.createTreeWalker(body, NodeFilter.SHOW_TEXT);
  const range = document.createRange();
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const owner = node.parentElement;
    if (!owner || !node.textContent?.trim() || !shown(owner)) continue;
    range.selectNodeContents(node);
    for (const rect of range.getClientRects()) record(rect, owner);
  }
  return spans;
}

function fitRestingEdge(body: HTMLElement): void {
  if (body.matches(":focus-within")) return;
  const box = body.getBoundingClientRect();
  const top = box.top + body.clientTop;
  const style = getComputedStyle(body);
  const trim = Number.parseFloat(style.marginBottom) || 0;
  const height = body.clientHeight + trim;
  let next = 0;
  if (body.scrollTop <= 1 && height > 0 && body.scrollHeight > height + 1) {
    const bottom = top + height;
    const edge = wholePanelEdge(bottom, contentSpans(body, bottom));
    const padding = Number.parseFloat(style.paddingTop) + Number.parseFloat(style.paddingBottom);
    next = Math.min(Math.ceil(bottom - Math.max(edge, top)), Math.max(0, Math.floor(height - padding)));
  }
  if (next === trim) return;
  if (next > 0) body.style.setProperty(TRIM, `${next}px`);
  else body.style.removeProperty(TRIM);
}

/**
 * Fit a rail body's resting scroll viewport around complete lines and controls. Updates after
 * column or content size changes, and releases the trim when the body scrolls from the top.
 */
export function useRestingPanelEdge(ref: RefObject<HTMLDivElement | null>, enabled: boolean): void {
  useEffect(() => {
    const body = ref.current;
    const panel = body?.parentElement;
    if (!enabled || !body || !panel?.closest(".split-column.rail")) return;
    let frame = 0;
    const schedule = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        if (body.scrollTop > 1) body.style.removeProperty(TRIM);
        else fitRestingEdge(body);
      });
    };
    const resize = new ResizeObserver(schedule);
    const observeContent = () => {
      resize.disconnect();
      resize.observe(panel);
      for (const child of body.children) resize.observe(child);
      schedule();
    };
    const content = new MutationObserver(observeContent);
    content.observe(body, { childList: true, subtree: true, characterData: true });
    body.addEventListener("scroll", schedule, { passive: true });
    body.addEventListener("focusout", schedule);
    observeContent();
    return () => {
      cancelAnimationFrame(frame);
      resize.disconnect();
      content.disconnect();
      body.removeEventListener("scroll", schedule);
      body.removeEventListener("focusout", schedule);
      body.style.removeProperty(TRIM);
    };
  }, [ref, enabled]);
}

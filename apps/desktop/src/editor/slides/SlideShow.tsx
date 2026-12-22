// *Present* (plan 66, D12): a Markdown file as slides over the whole window, a modal dialog drawn
// into the body. The file is parsed by the preview's worker and cut by slides.ts; each slide is the
// preview's own component given a part of that tree, so links and images follow the preview's
// rules and nothing is made from an HTML string. Focus stays inside while it is open; its keys are
// `slideKey` (Esc leaves). Edits while presenting cut the file again and keep the current slide by
// its source line. *Full screen* puts the window itself in full screen (the desktop app only) and
// leaving restores what it was.

import { isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { ChevronLeft, ChevronRight, Maximize, X } from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { Root } from "hast";

import { Notice } from "@imperium/ui";
import { IconButton } from "../../components/IconButton";
import { LoadingState } from "../../components/LoadingState";
import { TOO_COMPLEX } from "../preview/parse.ts";
import { nextPrefix, Preview, useParsed, type PreviewActions, type PreviewFile } from "../preview/Preview.tsx";
import { dropFrontMatter, mapLine, slideAtLine, slideKey, splitSlides, type Slide } from "./slides.ts";
import "./slides.css";

/** A slide's size before it is scaled to the window, in interface pixels (16:9). */
const WIDTH = 1280;

type Deck = { tree: Root; text: string; slides: Slide[]; index: number };

const FOCUSABLE = 'button:not([disabled]), [href], input:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** Tab and Shift+Tab move through the show's own controls only, wrapping at both ends. */
function tabWithin(root: HTMLElement, back: boolean): void {
  const reachable = [...root.querySelectorAll<HTMLElement>(FOCUSABLE)];
  if (reachable.length === 0) return root.focus();
  const at = reachable.indexOf(document.activeElement as HTMLElement);
  const next = at < 0 ? (back ? reachable.length - 1 : 0) : (at + (back ? -1 : 1) + reachable.length) % reachable.length;
  reachable[next].focus();
}

/** The window's full screen for the show: toggled by the user, put back as it was on leaving. */
function useFullScreen(report: (problem: string) => void): (() => void) | null {
  const before = useRef<boolean | null>(null);
  const open = useRef(true);
  useEffect(() => {
    open.current = true;
    return () => {
      open.current = false;
      if (before.current !== null) void getCurrentWindow().setFullscreen(before.current).catch(() => undefined);
    };
  }, []);
  if (!isTauri()) return null;
  return () => {
    const own = getCurrentWindow();
    own
      .isFullscreen()
      .then((full) => {
        if (!open.current) return undefined;
        before.current ??= full;
        return own.setFullscreen(!full);
      })
      .catch((failure: unknown) => report(`Could not change full screen: ${failure instanceof Error ? failure.message : String(failure)}`));
  };
}

export function SlideShow({
  text,
  name,
  file,
  actions,
  onClose,
}: {
  text: string;
  name: string;
  file: PreviewFile;
  actions: PreviewActions;
  /** Leaves the show; `line` is the source line of the slide left. */
  onClose: (line: number) => void;
}) {
  const [prefix] = useState(nextPrefix);
  const source = useMemo(() => dropFrontMatter(text), [text]);
  const state = useParsed(source, prefix);
  const [deck, setDeck] = useState<Deck | null>(null);
  // A new parse is cut again, staying on the slide that holds the current one's line.
  if (state.kind === "tree" && deck?.tree !== state.tree) {
    const slides = splitSlides(state.tree);
    const line = deck?.slides[deck.index]?.line;
    const index = deck && line !== undefined ? slideAtLine(slides, mapLine(deck.text, text, line)) : 0;
    setDeck({ tree: state.tree, text, slides, index });
  }
  const count = deck?.slides.length ?? 0;
  const index = deck?.index ?? 0;
  const slide = deck?.slides[index];
  const position = slide ? `Slide ${index + 1} of ${count}` : "";

  // Filled after it is drawn, so the first slide is announced too.
  const [announced, setAnnounced] = useState("");
  useEffect(() => setAnnounced(position), [position]);

  const [problem, setProblem] = useState<string | null>(null);
  const fullScreen = useFullScreen(setProblem);
  const go = (next: number) => setDeck((current) => current && { ...current, index: Math.max(0, Math.min(next, current.slides.length - 1)) });
  const leave = () => onClose(slide?.line ?? 1);

  const root = useRef<HTMLDivElement>(null);
  // The keyboard starts in the show, and comes back to it when the slide that held it goes.
  useEffect(() => {
    if (!root.current?.contains(document.activeElement)) root.current?.focus();
  }, [index]);

  const typed = useRef("");
  const onKey = useRef<(event: KeyboardEvent) => void>(() => undefined);
  onKey.current = (event) => {
    const show = root.current;
    const target = event.target as Node;
    // A dialog over the show (the link confirmation) keeps its own keys.
    if (!show || (target !== document.body && !show.contains(target))) return;
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const claim = () => {
      event.preventDefault();
      event.stopPropagation();
    };
    if (event.key === "Tab") {
      claim();
      tabWithin(show, event.shiftKey);
      return;
    }
    // Enter and Space on a control press it.
    if ((event.key === "Enter" || event.key === " ") && typed.current === "" && target instanceof Element && target.closest("button, input, [href]")) return;
    const result = slideKey(event.key, typed.current, index, count);
    if (!result) return;
    claim();
    typed.current = result.typed;
    if (result.action === "exit") leave();
    else if (result.action === "full-screen") fullScreen?.();
    else go(result.index);
  };
  useEffect(() => {
    const listen = (event: KeyboardEvent) => onKey.current(event);
    window.addEventListener("keydown", listen, true);
    return () => window.removeEventListener("keydown", listen, true);
  }, []);

  // The slide keeps its own size and is scaled to the room there is.
  const room = useRef<HTMLDivElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const area = room.current;
    const frame = stage.current;
    if (!area || !frame) return;
    const fit = () => {
      if (frame.offsetWidth === 0) return;
      frame.style.setProperty("--slide-scale", String(Math.min(area.clientWidth / frame.offsetWidth, area.clientHeight / frame.offsetHeight)));
    };
    fit();
    const observer = new ResizeObserver(fit);
    observer.observe(area);
    observer.observe(frame);
    return () => observer.disconnect();
  }, []);

  // The slide's preview is drawn anew for each slide, so each starts at its top.
  const scroller = useRef<HTMLDivElement>(null);

  const part = useMemo(() => (slide ? { tree: { type: "root" as const, children: slide.nodes }, prefix, label: `Contents of the slide from ${name}` } : null), [slide, prefix, name]);

  return createPortal(
    <div ref={root} className="slide-show" role="dialog" aria-modal="true" aria-label={`Presentation of ${name}`} tabIndex={-1}>
      <div ref={room} className="slide-room">
        <div ref={stage} className="slide-stage" style={{ width: `calc(${WIDTH} * var(--px))` }}>
          {state.kind === "parsing" && !deck && <LoadingState label="Preparing the slides…" />}
          {state.kind === "too-complex" && (
            <Notice tone="warn" title={TOO_COMPLEX}>
              {state.reason}
            </Notice>
          )}
          {deck && count === 0 && <Notice tone="info">This file has nothing to present.</Notice>}
          {part && (
            <section key={index} className="slide" aria-roledescription="slide" aria-label={position}>
              <Preview text="" name={name} file={file} actions={actions} scroller={scroller} part={part} />
            </section>
          )}
        </div>
      </div>
      {problem && <Notice tone="danger">{problem}</Notice>}
      <div className="slide-controls">
        <IconButton icon={ChevronLeft} label="Previous slide" onClick={() => go(index - 1)} />
        <span className="slide-position muted" aria-hidden="true">
          {slide ? `${index + 1} / ${count}` : ""}
        </span>
        <IconButton icon={ChevronRight} label="Next slide" onClick={() => go(index + 1)} />
        {fullScreen && <IconButton icon={Maximize} label="Full screen" tooltip="Full screen (F)" onClick={fullScreen} />}
        <IconButton icon={X} label="Exit presentation" tooltip="Exit presentation (Esc)" onClick={leave} />
      </div>
      <p className="visually-hidden" role="status" aria-live="polite">
        {announced}
      </p>
    </div>,
    document.body,
  );
}

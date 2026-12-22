// A Markdown file in the Files panel: the source (the viewer, passed as `children`) and the preview
// beside it, or under it in a narrow panel. *Preview* (a toggle, on by default) shows or hides the
// preview; above `PREVIEW_MAX_BYTES` the source shows alone and says why. The two scroll together
// both ways: the source's top line brings the preview's block for that line to the top, and the
// preview's top block brings its line to the top of the source. Programmatic scrolls on one side are
// not echoed back from the other: a side moved by the other follows nothing of its own for
// `SETTLE_MS` (the editor measures its lines after a jump and moves again, a side shorter than the
// other stops at its end, and a slow engine such as WebKit delivers those scrolls well after
// `ECHO_MS`; taking one for the user's scroll moved the preview off the heading an anchor had just
// shown and took the link tooltip with it). The user's own wheel, key, touch or press on a side
// ends that side's quiet at once, so a real scroll is followed straight away. *Present* (its button,
// or F5) shows the file as slides (editor/slides/); leaving puts the keyboard in the source at the
// line of the slide left.

import { EditorView } from "@codemirror/view";
import { Eye, Presentation } from "lucide-react";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";

import { Notice } from "@imperium/ui";
import { isCapturing } from "../../settings/shortcuts.ts";
import { formatBytes } from "../../files/content.ts";
import { MODAL_SELECTOR } from "../../tour/tourSteps.ts";
import { SlideShow } from "../slides/SlideShow.tsx";
import { PREVIEW_MAX_BYTES } from "./paths.ts";
import { Preview, type PreviewActions, type PreviewFile } from "./Preview.tsx";

/** How long after a programmatic scroll the other side's scroll events are ignored. */
const ECHO_MS = 120;
/** How long a side the other moved ignores its own scrolls, unless the user acts on it. */
const SETTLE_MS = 1500;

/** The top-level blocks of a preview, each with the source line it starts at. */
function blocks(preview: HTMLElement): { element: HTMLElement; line: number }[] {
  return [...preview.querySelectorAll<HTMLElement>(".md-body > [data-line]")].map((element) => ({ element, line: Number(element.dataset.line) }));
}

function useScrollSync(source: React.RefObject<HTMLDivElement | null>, preview: React.RefObject<HTMLDivElement | null>, shown: boolean) {
  useEffect(() => {
    if (!shown) return;
    const pane = preview.current;
    const host = source.current;
    if (!pane || !host) return;
    let view: EditorView | null = null;
    let quietUntil = { source: 0, preview: 0 };
    // When each side was last moved by the other (and where), until the user acts on it.
    let settling: { source: { line: number; until: number } | null; preview: { block: number; until: number } | null } = { source: null, preview: null };
    const editor = () => {
      if (view?.dom.isConnected) return view;
      const dom = host.querySelector<HTMLElement>(".cm-editor");
      view = dom ? EditorView.findFromDOM(dom) : null;
      return view;
    };

    /** The preview's top block, by index. */
    const topBlock = (list: { element: HTMLElement; line: number }[]) => {
      const paneTop = pane.getBoundingClientRect().top;
      return list.findIndex((block) => block.element.getBoundingClientRect().bottom > paneTop + 1);
    };

    const fromSource = () => {
      const current = editor();
      const now = performance.now();
      if (!current || now < quietUntil.source) return;
      const top = current.lineBlockAtHeight(current.scrollDOM.scrollTop);
      const line = current.state.doc.lineAt(top.from).number;
      // The editor settling where the preview just put it: not the user's scroll.
      const moved = settling.source;
      if (moved && now < moved.until) return;
      settling = { ...settling, source: null };
      const list = blocks(pane);
      let index = 0;
      list.forEach((block, at) => {
        if (block.line <= line) index = at;
      });
      const match = list[index];
      if (!match) return;
      quietUntil = { ...quietUntil, preview: now + ECHO_MS };
      pane.scrollTop += match.element.getBoundingClientRect().top - pane.getBoundingClientRect().top;
      // Where the preview really is: it too stops at its end.
      settling = { ...settling, preview: { block: topBlock(list), until: now + SETTLE_MS } };
    };
    const fromPreview = () => {
      const current = editor();
      const now = performance.now();
      if (!current || now < quietUntil.preview) return;
      const list = blocks(pane);
      const index = topBlock(list);
      const match = list[index];
      if (!match) return;
      // The preview settling where the source just put it (images, measured blocks): not the user's scroll.
      const moved = settling.preview;
      if (moved && now < moved.until) return;
      settling = { ...settling, preview: null };
      const doc = current.state.doc;
      const line = doc.line(Math.min(Math.max(1, match.line), doc.lines));
      quietUntil = { ...quietUntil, source: now + ECHO_MS };
      current.scrollDOM.scrollTop = current.lineBlockAt(line.from).top;
      // Where the source really is: a short source stops at its end, short of the line asked for.
      const landed = current.state.doc.lineAt(current.lineBlockAtHeight(current.scrollDOM.scrollTop).from).number;
      settling = { ...settling, source: { line: landed, until: now + SETTLE_MS } };
    };

    // The user's own scrolling of a side ends that side's settling at once.
    const userOn = (side: "source" | "preview") => () => {
      settling = { ...settling, [side]: null };
    };
    const inputs = ["wheel", "pointerdown", "keydown", "touchstart"] as const;
    const onSource = userOn("source");
    const onPreview = userOn("preview");
    for (const type of inputs) {
      host.addEventListener(type, onSource, { capture: true, passive: true });
      pane.addEventListener(type, onPreview, { passive: true });
    }

    // The editor's scroller exists once the viewer has mounted; listen on the host in the capture phase.
    host.addEventListener("scroll", fromSource, { capture: true, passive: true });
    pane.addEventListener("scroll", fromPreview, { passive: true });
    return () => {
      host.removeEventListener("scroll", fromSource, { capture: true });
      pane.removeEventListener("scroll", fromPreview);
      for (const type of inputs) {
        host.removeEventListener(type, onSource, { capture: true });
        pane.removeEventListener(type, onPreview);
      }
    };
  }, [source, preview, shown]);
}

/** Puts the keyboard in the source's text. */
function focusSource(host: HTMLElement | null): void {
  const dom = host?.querySelector<HTMLElement>(".cm-editor");
  if (dom) EditorView.findFromDOM(dom)?.focus();
}

/**
 * F5 starts the show while the file's toolbar is on screen and no dialog is over it; the page is
 * never reloaded by it then.
 */
function usePresentKey(toolbar: React.RefObject<HTMLDivElement | null>, start: (() => void) | null) {
  const run = useRef(start);
  run.current = start;
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "F5" || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
      if (event.defaultPrevented || isCapturing()) return;
      const bar = toolbar.current;
      if (!bar || bar.getClientRects().length === 0) return;
      const modals = document.querySelectorAll(MODAL_SELECTOR);
      const top = modals[modals.length - 1];
      // Over the show itself the key does nothing; a sheet holding the file does not stop it.
      if (top?.classList.contains("slide-show")) return event.preventDefault();
      if (!run.current || (top && !top.contains(bar))) return;
      event.preventDefault();
      run.current();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [toolbar]);
}

export function MarkdownSplit({
  size,
  text,
  name,
  file,
  actions,
  shown,
  onToggle,
  children,
}: {
  size: number;
  text: string;
  name: string;
  file: PreviewFile;
  actions: PreviewActions;
  /** Whether the preview is on (the panel keeps the choice). */
  shown: boolean;
  onToggle: () => void;
  /** The source: the viewer. */
  children: ReactNode;
}) {
  const source = useRef<HTMLDivElement>(null);
  const preview = useRef<HTMLDivElement>(null);
  const tooLarge = size > PREVIEW_MAX_BYTES;
  const showing = shown && !tooLarge;
  useScrollSync(source, preview, showing);

  // The file being presented: another one opened in the panel ends the show.
  const [presenting, setPresenting] = useState<string | null>(null);
  const key = `${file.root}:${file.path}`;
  const present = tooLarge ? null : () => setPresenting(key);
  const toolbar = useRef<HTMLDivElement>(null);
  usePresentKey(toolbar, present);
  // In the show a click on a block moves nothing, and a link to a file leaves the show for it.
  const showActions = useMemo<PreviewActions>(
    () => ({
      ...actions,
      onLine: () => undefined,
      openFile: (root, path) => {
        setPresenting(null);
        actions.openFile(root, path);
      },
    }),
    [actions],
  );

  return (
    <>
      <div ref={toolbar} className="md-toolbar">
        <button type="button" className="ghost small md-toggle" aria-pressed={showing} disabled={tooLarge} onClick={onToggle}>
          <Eye aria-hidden="true" />
          Preview
        </button>
        <button type="button" className="ghost small md-toggle" disabled={tooLarge} aria-keyshortcuts="F5" onClick={() => present?.()}>
          <Presentation aria-hidden="true" />
          Present
        </button>
        {tooLarge && <span className="muted">Preview is off for files over {formatBytes(PREVIEW_MAX_BYTES)}.</span>}
      </div>
      {tooLarge && shown && <Notice tone="info">This file is {formatBytes(size)}; the preview shows files up to {formatBytes(PREVIEW_MAX_BYTES)}.</Notice>}
      <div className={`md-split${showing ? " md-split-both" : ""}`}>
        <div ref={source} className="md-source">
          {children}
        </div>
        {showing && <Preview text={text} name={name} file={file} actions={actions} scroller={preview} />}
      </div>
      {!tooLarge && presenting === key && (
        <SlideShow
          text={text}
          name={name}
          file={file}
          actions={showActions}
          onClose={(line) => {
            setPresenting(null);
            // The source's cursor goes to that line, marked and brought into view.
            actions.onLine(line);
            focusSource(source.current);
          }}
        />
      )}
    </>
  );
}

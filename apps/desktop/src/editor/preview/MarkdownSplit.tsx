// A Markdown file in the Files panel: the source (the viewer, passed as `children`) and the preview
// beside it, or under it in a narrow panel. *Preview* (a toggle, on by default) shows or hides the
// preview; above `PREVIEW_MAX_BYTES` the source shows alone and says why. The two scroll together
// both ways: the source's top line brings the preview's block for that line to the top, and the
// preview's top block brings its line to the top of the source. Programmatic scrolls on one side are
// not echoed back from the other.

import { EditorView } from "@codemirror/view";
import { Eye } from "lucide-react";
import { useEffect, useRef, type ReactNode } from "react";

import { Notice } from "@imperium/ui";
import { formatBytes } from "../../files/content.ts";
import { PREVIEW_MAX_BYTES } from "./paths.ts";
import { Preview, type PreviewActions, type PreviewFile } from "./Preview.tsx";

/** How long after a programmatic scroll the other side's scroll events are ignored. */
const ECHO_MS = 120;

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
    const editor = () => {
      if (view?.dom.isConnected) return view;
      const dom = host.querySelector<HTMLElement>(".cm-editor");
      view = dom ? EditorView.findFromDOM(dom) : null;
      return view;
    };

    const fromSource = () => {
      const current = editor();
      if (!current || performance.now() < quietUntil.source) return;
      const top = current.lineBlockAtHeight(current.scrollDOM.scrollTop);
      const line = current.state.doc.lineAt(top.from).number;
      const list = blocks(pane);
      let match = list[0];
      for (const block of list) {
        if (block.line > line) break;
        match = block;
      }
      if (!match) return;
      quietUntil = { ...quietUntil, preview: performance.now() + ECHO_MS };
      pane.scrollTop += match.element.getBoundingClientRect().top - pane.getBoundingClientRect().top;
    };
    const fromPreview = () => {
      const current = editor();
      if (!current || performance.now() < quietUntil.preview) return;
      const paneTop = pane.getBoundingClientRect().top;
      const match = blocks(pane).find((block) => block.element.getBoundingClientRect().bottom > paneTop + 1);
      if (!match) return;
      const doc = current.state.doc;
      const line = doc.line(Math.min(Math.max(1, match.line), doc.lines));
      quietUntil = { ...quietUntil, source: performance.now() + ECHO_MS };
      current.scrollDOM.scrollTop = current.lineBlockAt(line.from).top;
    };

    // The editor's scroller exists once the viewer has mounted; listen on the host in the capture phase.
    host.addEventListener("scroll", fromSource, { capture: true, passive: true });
    pane.addEventListener("scroll", fromPreview, { passive: true });
    return () => {
      host.removeEventListener("scroll", fromSource, { capture: true });
      pane.removeEventListener("scroll", fromPreview);
    };
  }, [source, preview, shown]);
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

  return (
    <>
      <div className="md-toolbar">
        <button type="button" className="ghost small md-toggle" aria-pressed={showing} disabled={tooLarge} onClick={onToggle}>
          <Eye aria-hidden="true" />
          Preview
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
    </>
  );
}

// The read-only text view of the Files panel: CodeMirror 6 with line numbers, search, go to
// line, selection, and a language loaded on demand from `@codemirror/language-data` (D13). The
// text is only ever handed to the editor as a document, which draws it as text nodes, so a file
// that holds markup or script shows as source and runs nothing. Bidirectional controls,
// zero-width and control characters are drawn as visible markers (content.ts decides which).
// Colours come from the tokens in styles/panels.css; the editor's own theme is not used.

import { Compartment, EditorState, StateEffect, StateField, type Extension } from "@codemirror/state";
import { Decoration, EditorView, highlightSpecialChars, keymap, lineNumbers, type DecorationSet } from "@codemirror/view";
import { LanguageDescription, syntaxHighlighting } from "@codemirror/language";
import { languages } from "@codemirror/language-data";
import { gotoLine, openSearchPanel, search, searchKeymap } from "@codemirror/search";
import { classHighlighter } from "@lezer/highlight";
import { useEffect, useRef } from "react";

import { clampPosition, MARKED_CHARS, markerLabel } from "./content.ts";

/** What the panel's menu asks of the editor. */
export type ViewerApi = { find(): void; goToLine(): void; focus(): void };

/** A line (and column) to bring into view and mark; `key` changes for each request, so asking for the same line again scrolls again. */
export type ViewerTarget = { line?: number; column?: number; key: number };

const setTargetLine = StateEffect.define<number | null>();
const targetLine = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(value, transaction) {
    let next = value.map(transaction.changes);
    for (const effect of transaction.effects) {
      if (effect.is(setTargetLine)) next = effect.value === null ? Decoration.none : Decoration.set([Decoration.line({ class: "files-target-line" }).range(effect.value)]);
    }
    return next;
  },
  provide: (field) => EditorView.decorations.from(field),
});

/** One marker: the character's code point, with its name in `data-name`. */
function marker(code: number): HTMLElement {
  const { code: label, name } = markerLabel(code);
  const span = document.createElement("span");
  span.className = "files-marker";
  // The editor's content is a textbox, whose children assistive technology reads as plain text:
  // the code point is the text, and the name shows as the marker's tooltip.
  span.dataset.name = name;
  span.textContent = label;
  return span;
}

/** The extensions that do not depend on the file. */
function baseExtensions(label: string, language: Compartment, escape: () => boolean): Extension[] {
  return [
    EditorState.readOnly.of(true),
    EditorView.editable.of(false),
    // A read-only view is not focusable by default; the keyboard reaches it, scrolls it and searches it from here.
    EditorView.contentAttributes.of({ tabindex: "0", "aria-readonly": "true", "aria-label": label }),
    lineNumbers(),
    highlightSpecialChars({ specialChars: new RegExp(MARKED_CHARS.source, "gu"), render: (code) => marker(code) }),
    syntaxHighlighting(classHighlighter),
    search({ top: true }),
    keymap.of(searchKeymap),
    // After the search keymap, so Escape closes an open search first; then it leaves the editor.
    keymap.of([{ key: "Escape", run: escape }]),
    targetLine,
    language.of([]),
  ];
}

export function Viewer({
  text,
  name,
  highlight,
  label,
  target,
  onReady,
  onEscape,
}: {
  text: string;
  /** The file's name, which picks the language. */
  name: string;
  /** Off for a very large file or a very long line (content.ts). */
  highlight: boolean;
  /** The editor's accessible name. */
  label: string;
  target: ViewerTarget | null;
  /** Called with the editor's actions when it exists, and with null when it goes. */
  onReady?: (api: ViewerApi | null) => void;
  /** Escape in the text (no search open): true when it moved the keyboard elsewhere. */
  onEscape?: () => boolean;
}) {
  const host = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const language = useRef(new Compartment());
  const first = useRef({ text, label, target });
  const ready = useRef(onReady);
  ready.current = onReady;
  const escape = useRef(onEscape);
  escape.current = onEscape;

  // The editor lives as long as the file does: the panel keys this component by path.
  useEffect(() => {
    if (!host.current) return;
    const created = new EditorView({ parent: host.current, state: EditorState.create({ doc: first.current.text, extensions: baseExtensions(first.current.label, language.current, () => escape.current?.() ?? false) }) });
    view.current = created;
    ready.current?.({ find: () => void openSearchPanel(created), goToLine: () => void gotoLine(created), focus: () => created.focus() });
    return () => {
      ready.current?.(null);
      created.destroy();
      view.current = null;
    };
  }, []);

  // A refreshed file replaces the document; the scroll position stays where it was.
  useEffect(() => {
    const current = view.current;
    if (!current || current.state.doc.toString() === text) return;
    current.dispatch({ changes: { from: 0, to: current.state.doc.length, insert: text } });
  }, [text]);

  // The language is loaded when the file has one, and only for a file worth highlighting.
  useEffect(() => {
    const current = view.current;
    if (!current) return;
    let live = true;
    const description = highlight ? LanguageDescription.matchFilename(languages, name) : null;
    if (!description) {
      current.dispatch({ effects: language.current.reconfigure([]) });
      return;
    }
    description
      .load()
      .then((support) => {
        if (live && view.current === current) current.dispatch({ effects: language.current.reconfigure(support) });
      })
      // A language that fails to load leaves the text plain.
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [name, highlight]);

  // Bring the requested line into view and mark it.
  const targetKey = target?.key;
  useEffect(() => {
    const current = view.current;
    if (!current || target === null) return;
    const doc = current.state.doc;
    const position = clampPosition(target.line, target.column, doc.lines, (line) => doc.line(line).length);
    const line = doc.line(position.line);
    const at = line.from + position.column - 1;
    current.dispatch({
      selection: { anchor: at },
      effects: [EditorView.scrollIntoView(at, { y: "center" }), setTargetLine.of(target.line === undefined ? null : line.from)],
    });
    // Only a new request moves the view.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [targetKey]);

  return <div ref={host} className="files-viewer" />;
}

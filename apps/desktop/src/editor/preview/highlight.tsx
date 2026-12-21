// A fenced code block in the preview, highlighted with the viewer's languages
// (`@codemirror/language-data`) and `@lezer/highlight`'s `highlightCode` into React spans with the
// `tok-*` classes the viewer's theme colours. Never HTML strings. The text shows plain at once and
// gains colour when its language has loaded; a long block stays plain.

import { LanguageDescription } from "@codemirror/language";
import { languages } from "@codemirror/language-data";
import { classHighlighter, highlightCode } from "@lezer/highlight";
import { useEffect, useState, type ReactNode } from "react";

/** The longest block that is highlighted. */
const HIGHLIGHT_MAX_CHARS = 100_000;

type Piece = { text: string; classes: string };

async function piecesOf(code: string, language: string): Promise<Piece[] | null> {
  const description = LanguageDescription.matchLanguageName(languages, language, true);
  if (!description) return null;
  const support = await description.load();
  const tree = support.language.parser.parse(code);
  const pieces: Piece[] = [];
  highlightCode(
    code,
    tree,
    classHighlighter,
    (text, classes) => pieces.push({ text, classes }),
    () => pieces.push({ text: "\n", classes: "" }),
  );
  return pieces;
}

export function CodeBlock({ code, language, line }: { code: string; language: string | null; line?: number }) {
  const [pieces, setPieces] = useState<{ code: string; pieces: Piece[] } | null>(null);
  useEffect(() => {
    if (!language || code.length > HIGHLIGHT_MAX_CHARS) return;
    let live = true;
    piecesOf(code, language)
      .then((found) => live && found && setPieces({ code, pieces: found }))
      // A language that fails to load leaves the block plain.
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [code, language]);
  let body: ReactNode = code;
  if (pieces && pieces.code === code) body = pieces.pieces.map((piece, index) => (piece.classes ? <span key={index} className={piece.classes}>{piece.text}</span> : piece.text));
  return (
    <pre className="md-code" tabIndex={0} data-line={line}>
      <code>{body}</code>
    </pre>
  );
}

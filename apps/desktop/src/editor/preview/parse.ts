// The Markdown parse the preview's worker runs (worker.ts): `remark-parse` with `remark-gfm`, then
// `remark-rehype` without `allowDangerousHtml`, into a HAST tree the main thread turns into React
// elements (render.tsx). Raw HTML in the file becomes literal text. A file whose nesting or size
// would stall the window is refused as "too complex": a cheap scan of line prefixes before parsing
// (block quotes and list markers deeper than `MAX_DEPTH`), a stack overflow while parsing, and the
// tree's depth and node count after it. The worker's host adds the time bound (host.ts). Pure:
// tested by test/markdownPreview.test.ts.

import type { Element, ElementContent, Root as HastRoot } from "hast";
import type { Html, Parents } from "mdast";
import remarkGfm from "remark-gfm";
import remarkParse from "remark-parse";
import remarkRehype from "remark-rehype";
import { unified } from "unified";

/** The deepest tree the preview renders. */
export const MAX_DEPTH = 200;
/** The most nodes the preview renders. */
export const MAX_NODES = 200_000;

export type ParseResult = { kind: "tree"; tree: HastRoot } | { kind: "too-complex"; reason: string };

export const TOO_COMPLEX = "This file is too complex to preview.";

/**
 * The deepest run of container markers (`>` and list markers, with the indentation in front of a
 * marker counted as two columns a level) at the start of any line: a lower bound on the tree's
 * depth that costs one pass over the text.
 */
export function prefixDepth(source: string): number {
  let deepest = 0;
  let at = 0;
  const length = source.length;
  while (at < length) {
    let depth = 0;
    // One line.
    for (;;) {
      let spaces = 0;
      while (at < length && (source[at] === " " || source[at] === "\t")) {
        spaces += source[at] === "\t" ? 4 : 1;
        at++;
      }
      const char = source[at];
      if (char === ">") {
        depth += 1 + Math.floor(spaces / 2);
        at++;
        continue;
      }
      if ((char === "-" || char === "*" || char === "+") && (source[at + 1] === " " || source[at + 1] === "\t")) {
        depth += 1 + Math.floor(spaces / 2);
        at += 2;
        continue;
      }
      let digits = 0;
      while (digits < 10 && source[at + digits] >= "0" && source[at + digits] <= "9") digits++;
      if (digits > 0 && digits < 10 && (source[at + digits] === "." || source[at + digits] === ")") && (source[at + digits + 1] === " " || source[at + digits + 1] === "\t")) {
        depth += 1 + Math.floor(spaces / 2);
        at += digits + 2;
        continue;
      }
      break;
    }
    if (depth > deepest) deepest = depth;
    const end = source.indexOf("\n", at);
    at = end < 0 ? length : end + 1;
  }
  return deepest;
}

/** The depth and node count of a tree, walked without recursion; stops counting past the limits. */
export function measure(root: { children?: unknown[] }): { depth: number; nodes: number } {
  let depth = 0;
  let nodes = 0;
  const stack: [{ children?: unknown[] }, number][] = [[root, 0]];
  while (stack.length > 0) {
    const [node, level] = stack.pop()!;
    nodes++;
    if (level > depth) depth = level;
    if (depth > MAX_DEPTH || nodes > MAX_NODES) break;
    for (const child of node.children ?? []) stack.push([child as { children?: unknown[] }, level + 1]);
  }
  return { depth, nodes };
}

/** Raw HTML as literal text: a paragraph of its own at block level, plain text inside a paragraph. */
function htmlAsText(_state: unknown, node: Html, parent: Parents | undefined): ElementContent {
  const text: ElementContent = { type: "text", value: node.value };
  const block = parent === undefined || parent.type === "root" || parent.type === "blockquote" || parent.type === "listItem" || parent.type === "footnoteDefinition";
  if (!block) return text;
  const element: Element = { type: "element", tagName: "p", properties: { className: ["md-raw"] }, children: [text] };
  if (node.position) element.position = node.position;
  return element;
}

/** Parses `source`; `prefix` starts every id the pipeline makes (footnotes), so none collides with the app's. */
export function parseMarkdown(source: string, prefix: string): ParseResult {
  if (prefixDepth(source) > MAX_DEPTH) return { kind: "too-complex", reason: "Its lists or quotes nest too deeply." };
  try {
    const processor = unified()
      .use(remarkParse)
      .use(remarkGfm)
      .use(remarkRehype, { clobberPrefix: prefix, handlers: { html: htmlAsText as never } });
    const mdast = processor.parse(source);
    const first = measure(mdast);
    if (first.depth > MAX_DEPTH) return { kind: "too-complex", reason: "It nests too deeply." };
    if (first.nodes > MAX_NODES) return { kind: "too-complex", reason: "It has too many parts." };
    const tree = processor.runSync(mdast) as HastRoot;
    const second = measure(tree);
    if (second.depth > MAX_DEPTH) return { kind: "too-complex", reason: "It nests too deeply." };
    if (second.nodes > MAX_NODES) return { kind: "too-complex", reason: "It has too many parts." };
    return { kind: "tree", tree };
  } catch (failure) {
    if (failure instanceof RangeError) return { kind: "too-complex", reason: "It nests too deeply." };
    throw failure;
  }
}

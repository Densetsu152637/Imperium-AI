// A Markdown file as slides (plan 66, stage E6): the whole file is parsed once by the preview's
// worker, and the tree is cut at its top-level thematic breaks (`---`, `***`, `___`), so a `---`
// inside a code fence, a list or a quote, or under a setext heading (which is a heading), cuts
// nothing. Without such a break it is cut before each level 1 and 2 heading. Front matter is
// dropped and empty slides are left out. Cutting the tree, not the source, keeps the file's link
// and footnote definitions for every slide. Pure: tested by test/slides.test.ts.

import type { Element, Root, RootContent } from "hast";

/** One slide: its top-level nodes and the source line its first element starts at. */
export type Slide = { nodes: RootContent[]; line: number };

/** The furthest line a front-matter block may close on. */
const FRONT_MATTER_LINES = 100;

/**
 * `source` with a leading YAML front-matter block (`---` on line 1 to the next `---` or `...`
 * within the first 100 lines) emptied, so every later line keeps its number.
 */
export function dropFrontMatter(source: string): string {
  const lines = source.replace(/^\uFEFF/, "").split("\n");
  if (lines[0].trimEnd() !== "---") return source;
  const end = lines.findIndex((line, at) => at > 0 && at < FRONT_MATTER_LINES && ["---", "..."].includes(line.trimEnd()));
  if (end < 0) return source;
  return lines.map((line, at) => (at <= end ? "" : line)).join("\n");
}

const isElement = (node: RootContent): node is Element => node.type === "element";
const isFootnotes = (node: RootContent): boolean => isElement(node) && node.tagName === "section" && node.properties.dataFootnotes !== undefined;

/** The slides of a parsed file, in order. The footnotes' section stays with the last one. */
export function splitSlides(tree: Root): Slide[] {
  const footnotes = tree.children.filter(isFootnotes);
  const body = tree.children.filter((node) => !isFootnotes(node));
  const byBreaks = body.some((node) => isElement(node) && node.tagName === "hr");
  const chunks: RootContent[][] = [[]];
  for (const node of body) {
    const tag = isElement(node) ? node.tagName : "";
    if (byBreaks && tag === "hr") chunks.push([]);
    else if (!byBreaks && (tag === "h1" || tag === "h2")) chunks.push([node]);
    else chunks[chunks.length - 1].push(node);
  }
  const slides: Slide[] = [];
  for (const nodes of chunks) {
    const first = nodes.find(isElement);
    if (first) slides.push({ nodes, line: first.position?.start.line ?? slides[slides.length - 1]?.line ?? 1 });
  }
  const last = slides[slides.length - 1];
  if (last) last.nodes = [...last.nodes, ...footnotes];
  return slides;
}

/** The slide a source line belongs to: the last one starting at or before it, else the first. */
export function slideAtLine(slides: readonly Slide[], line: number): number {
  let index = 0;
  slides.forEach((slide, at) => {
    if (slide.line <= line) index = at;
  });
  return index;
}

/**
 * Where line `line` of `before` is in `after`: lines added or removed above it move it. Inside the
 * changed region (edits both above and below the line) the same text is looked for there, nearest to
 * where the change in length puts it; an unchanged line elsewhere with that text is another line.
 */
export function mapLine(before: string, after: string, line: number): number {
  const from = before.split("\n");
  const to = after.split("\n");
  const shorter = Math.min(from.length, to.length);
  let same = 0;
  while (same < shorter && from[same] === to[same]) same++;
  if (line <= same) return line;
  let tail = 0;
  while (tail < shorter - same && from[from.length - 1 - tail] === to[to.length - 1 - tail]) tail++;
  const moved = line + to.length - from.length;
  if (line > from.length - tail) return moved;
  let found: number | undefined;
  to.forEach((text, at) => {
    if (at >= same && at < to.length - tail && text === from[line - 1] && (found === undefined || Math.abs(at + 1 - moved) < Math.abs(found - moved))) found = at + 1;
  });
  if (found !== undefined) return found;
  return Math.max(same + 1, Math.min(line, to.length - tail));
}

/** What a key press does in the show. `typed` is the slide number being typed. */
export type KeyResult = { index: number; typed: string; action?: "exit" | "full-screen" };

const FORWARD = ["ArrowRight", "ArrowDown", "PageDown", " ", "Enter"];
const BACK = ["ArrowLeft", "ArrowUp", "PageUp", "Backspace"];

/** The show's keys; null for a key it leaves alone. */
export function slideKey(key: string, typed: string, index: number, count: number): KeyResult | null {
  const at = (next: number): KeyResult => ({ index: Math.max(0, Math.min(next, count - 1)), typed: "" });
  if (/^\d$/.test(key)) return { index, typed: (typed + key).slice(-4) };
  if (key === "Enter" && typed !== "") return at(Number(typed) - 1);
  if (FORWARD.includes(key)) return at(index + 1);
  if (BACK.includes(key)) return at(index - 1);
  if (key === "Home") return at(0);
  if (key === "End") return at(count - 1);
  if (key === "Escape") return { index, typed: "", action: "exit" };
  if (key === "f" || key === "F") return { index, typed: "", action: "full-screen" };
  return null;
}

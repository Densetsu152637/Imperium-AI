// The HAST tree from the worker, made safe to render: only the elements in `ALLOWED` stay (any other
// is replaced by its text), each keeps only the properties named for it, no `style`, no event
// handler, no id that does not start with the tab's prefix. Headings get prefixed ids for `#anchor`
// links (GitHub's slugs). Every top-level block carries its first source line (`data-line`) for the
// scroll sync and for a click that moves the editor's cursor. Links stay `a` elements here with
// their address in `href`: the renderer draws each as a button (render.tsx), never an anchor. Pure:
// tested by test/markdownPreview.test.ts.

import type { Element, ElementContent, Properties, Root, RootContent } from "hast";

/** The elements a rendered file may contain. `a` and `img` are drawn by the preview's own components. */
export const ALLOWED = new Set([
  "h1", "h2", "h3", "h4", "h5", "h6", "p", "em", "strong", "del", "ul", "ol", "li", "input", "table", "thead", "tbody",
  "tr", "th", "td", "blockquote", "pre", "code", "hr", "br", "img", "section", "sup", "a",
]);

/**
 * The most code, in characters, a preview highlights; blocks past it show plain, so a file of many
 * large fenced blocks cannot hold the window's thread while it is coloured.
 */
export const HIGHLIGHT_TOTAL_CHARS = 200_000;

/** Classes the pipeline sets that the stylesheet uses; any other is dropped. */
const CLASSES = new Set(["md-raw", "contains-task-list", "task-list-item", "footnotes", "sr-only", "data-footnote-backref"]);

/** Every element the DOM of a preview may hold: the file's, and the preview's own (buttons, spans, placeholders). */
export const RENDERED = new Set([...ALLOWED, "div", "span", "button", "figure", "figcaption"].filter((tag) => tag !== "a"));

const textOf = (node: ElementContent | RootContent): string =>
  node.type === "text" ? node.value : node.type === "element" ? node.children.map(textOf).join("") : "";

/** GitHub's heading slug: lower case, punctuation removed, spaces to hyphens. */
export function slug(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^\p{L}\p{M}\p{N}\p{Pc} -]/gu, "")
    .replace(/ /g, "-");
}

function keep(tag: string, properties: Properties, prefix: string): Properties {
  const kept: Properties = {};
  const id = properties.id;
  if (typeof id === "string" && id.startsWith(prefix)) kept.id = id;
  const classes = Array.isArray(properties.className) ? properties.className.map(String) : [];
  const language = classes.find((name) => name.startsWith("language-"));
  // The footnotes' hidden heading uses the app's own hidden-label class.
  const known = classes.filter((name) => CLASSES.has(name)).map((name) => (name === "sr-only" ? "visually-hidden" : name));
  if (tag === "code" && language) known.push(language.replace(/[^\w+#.-]/g, ""));
  if (known.length > 0) kept.className = known;
  switch (tag) {
    case "a":
      if (typeof properties.href === "string") kept.href = properties.href;
      if (properties.dataFootnoteRef !== undefined) kept.dataFootnoteRef = true;
      if (properties.dataFootnoteBackref !== undefined) kept.dataFootnoteBackref = true;
      if (typeof properties.ariaLabel === "string") kept.ariaLabel = properties.ariaLabel;
      break;
    case "img":
      if (typeof properties.src === "string") kept.src = properties.src;
      if (typeof properties.alt === "string") kept.alt = properties.alt;
      if (typeof properties.title === "string") kept.title = properties.title;
      break;
    case "input":
      kept.type = "checkbox";
      kept.checked = properties.checked === true;
      kept.disabled = true;
      break;
    case "ol":
      if (typeof properties.start === "number") kept.start = properties.start;
      break;
    case "td":
    case "th":
      if (typeof properties.align === "string" && /^(left|center|right)$/.test(properties.align)) {
        kept.className = [...((kept.className as string[] | undefined) ?? []), `md-align-${properties.align}`];
      }
      break;
    case "section":
      if (properties.dataFootnotes !== undefined) kept.className = ["footnotes"];
      break;
    default:
  }
  return kept;
}

/** The sanitised copy of `tree`. */
export function sanitizeTree(tree: Root, prefix: string): Root {
  const slugs = new Map<string, number>();
  const headingId = (text: string): string => {
    const base = slug(text) || "section";
    const seen = slugs.get(base) ?? 0;
    slugs.set(base, seen + 1);
    return `${prefix}${seen === 0 ? base : `${base}-${seen}`}`;
  };

  // Recursive: the worker refused any tree deeper than MAX_DEPTH (parse.ts).
  const convert = (node: ElementContent): ElementContent[] => {
    if (node.type === "text") return [{ type: "text", value: node.value }];
    if (node.type !== "element") return [];
    if (!ALLOWED.has(node.tagName)) {
      const text = textOf(node);
      return text === "" ? [] : [{ type: "text", value: text }];
    }
    if (node.tagName === "input" && node.properties.type !== "checkbox") return [];
    const properties = keep(node.tagName, node.properties, prefix);
    if (/^h[1-6]$/.test(node.tagName) && properties.id === undefined) properties.id = headingId(textOf(node));
    const element: Element = { type: "element", tagName: node.tagName, properties, children: [] };
    if (node.position) element.position = node.position;
    element.children = node.children.flatMap(convert);
    return [element];
  };

  const children: RootContent[] = [];
  for (const child of tree.children) {
    for (const converted of convert(child as ElementContent)) {
      if (converted.type === "element" && child.position) converted.properties.dataLine = child.position.start.line;
      children.push(converted);
    }
  }
  limitHighlighting(children);
  return { type: "root", children };
}

/** Marks code blocks past `HIGHLIGHT_TOTAL_CHARS` (in document order) `dataPlain`, so they are not highlighted. */
function limitHighlighting(children: RootContent[]): void {
  let left = HIGHLIGHT_TOTAL_CHARS;
  const stack = [...children].reverse();
  while (stack.length > 0) {
    const node = stack.pop()!;
    if (node.type !== "element") continue;
    if (node.tagName === "pre") {
      const size = textOf(node).length;
      if (size > left) node.properties.dataPlain = true;
      else left -= size;
      continue;
    }
    for (let index = node.children.length - 1; index >= 0; index--) stack.push(node.children[index] as RootContent);
  }
}

/** The source line of each top-level block, in order: what the scroll sync maps between. */
export function blockLines(tree: Root): number[] {
  return tree.children.flatMap((child) => (child.type === "element" && typeof child.properties.dataLine === "number" ? [child.properties.dataLine] : []));
}

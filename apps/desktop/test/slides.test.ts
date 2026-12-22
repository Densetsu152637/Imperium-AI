// The slides' rules without a window (src/editor/slides/slides.ts, plan 66 stage E6): where a file
// is cut, the front matter, the slide for a source line, a line carried across an edit, and the
// show's keys. The files are parsed by the preview's own parse. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { Element } from "hast";

import { parseMarkdown } from "../src/editor/preview/parse.ts";
import { dropFrontMatter, mapLine, slideAtLine, slideKey, splitSlides, type Slide } from "../src/editor/slides/slides.ts";

function slides(source: string): Slide[] {
  const result = parseMarkdown(dropFrontMatter(source), "md-1-");
  assert.equal(result.kind, "tree");
  return result.kind === "tree" ? splitSlides(result.tree) : [];
}

const tags = (slide: Slide): string[] => slide.nodes.filter((node): node is Element => node.type === "element").map((node) => node.tagName);
const lines = (source: string): number[] => slides(source).map((slide) => slide.line);

test("two top-level breaks make three slides, and the breaks are on none", () => {
  const deck = slides("One\n\n---\n\nTwo\n\n---\n\nThree\n");
  assert.deepEqual(deck.map(tags), [["p"], ["p"], ["p"]]);
  assert.deepEqual(deck.map((slide) => slide.line), [1, 5, 9]);
});

test("a --- in a code fence, a list item, a quote or under a setext heading cuts nothing", () => {
  for (const source of ["a\n\n```\n---\n```\n\nb\n", "- a\n\n  ---\n\n  b\n", "> a\n>\n> ---\n>\n> b\n", "Title\n---\n\nbody\n"]) {
    assert.equal(slides(source).length, 1, JSON.stringify(source));
  }
});

test("front matter is dropped and later lines keep their numbers", () => {
  assert.deepEqual(lines("---\ntitle: T\n---\n\nOne\n\n---\n\nTwo\n"), [5, 9]);
  assert.deepEqual(lines("---\r\ntitle: T\r\n...\r\n\r\nOne\r\n"), [5]);
  assert.equal(dropFrontMatter("---\nnever closed\n"), "---\nnever closed\n");
  assert.equal(dropFrontMatter("text\n---\n"), "text\n---\n");
});

test("*** and ___ cut too", () => {
  assert.equal(slides("a\n\n***\n\nb\n\n___\n\nc\n").length, 3);
});

test("a file with no break is cut before each level 1 and 2 heading", () => {
  const deck = slides("intro\n\n# A\n\n### deeper\n\n## B\n\ntext\n");
  assert.deepEqual(deck.map(tags), [["p"], ["h1", "h3"], ["h2", "p"]]);
});

test("empty slides are dropped", () => {
  assert.equal(slides("---\n\n---\n\na\n\n---\n\n[x]: https://example.com\n\n---\n").length, 1);
  assert.deepEqual(slides(""), []);
});

test("footnotes stay with the last slide, not on one of their own", () => {
  const deck = slides("a[^1]\n\n---\n\nb\n\n---\n\n[^1]: note\n");
  assert.deepEqual(deck.map(tags), [["p"], ["p", "section"]]);
});

test("the slide for a source line", () => {
  const deck = slides("\nOne\n\n---\n\nTwo\n\n---\n\nThree\n");
  assert.deepEqual([1, 2, 5, 6, 9, 10, 99].map((line) => slideAtLine(deck, line)), [0, 0, 0, 1, 1, 2, 2]);
});

test("a line moves with what is added or removed above it", () => {
  const before = "a\n\n---\n\nb\n";
  assert.equal(mapLine(before, "new\n\n---\n\n" + before, 5), 9);
  assert.equal(mapLine("x\ny\n" + before, before, 7), 5);
  assert.equal(mapLine(before, "a\n\n---\n\nb\nmore\n", 5), 5);
  assert.equal(mapLine(before, "a\n\n---\n\nchanged\n", 5), 5);
});

test("a line edited around on both sides is found again by its text", () => {
  const talk = ["# One", "", "First.", "", "---", "", "# Two", "", "Second.", "", "---", "", "# Three", "", "Third.", ""].join("\n");
  const edited = `# Zero\n\n---\n\n${talk.replace("Second.", "Second, edited.")}`;
  assert.equal(mapLine(talk, edited, 7), 11);
  // Of several equal lines, the one nearest to where the change in length puts it.
  assert.equal(mapLine("a\n## N\nb\n", "## N\nnew\n## N\nc\n", 2), 3);
  // A reworded line stays put: the same text on another, unchanged slide is not it.
  const repeated = ["## Demo", "", "a", "", "---", "", "## Demo", "", "b", ""];
  assert.equal(mapLine(repeated.join("\n"), ["## Demo one", ...repeated.slice(1)].join("\n"), 1), 1);
});

test("the show's keys", () => {
  for (const key of ["ArrowRight", "ArrowDown", "PageDown", " ", "Enter"]) assert.equal(slideKey(key, "", 0, 3)?.index, 1, key);
  for (const key of ["ArrowLeft", "ArrowUp", "PageUp", "Backspace"]) assert.equal(slideKey(key, "", 2, 3)?.index, 1, key);
  assert.equal(slideKey("End", "", 0, 3)?.index, 2);
  assert.equal(slideKey("Home", "", 2, 3)?.index, 0);
  assert.equal(slideKey("ArrowRight", "", 2, 3)?.index, 2);
  assert.deepEqual(slideKey("2", "", 0, 3), { index: 0, typed: "2" });
  assert.deepEqual(slideKey("Enter", "2", 0, 3), { index: 1, typed: "" });
  assert.equal(slideKey("Enter", "99", 0, 3)?.index, 2);
  assert.equal(slideKey("Escape", "", 1, 3)?.action, "exit");
  assert.equal(slideKey("f", "", 1, 3)?.action, "full-screen");
  assert.equal(slideKey("Tab", "", 1, 3), null);
});

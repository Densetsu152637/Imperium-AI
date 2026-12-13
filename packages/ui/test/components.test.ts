// The shared components render the markup the desktop's copies rendered before they moved
// (snapshots.json, recorded from those copies), and the markdown component never emits raw HTML.
// Run with `pnpm -F @imperium/ui test` (node's test runner).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import * as ui from "../src/index.ts";
import { cases } from "./fixtures.tsx";

const snapshots: Record<string, string> = JSON.parse(readFileSync(new URL("./snapshots.json", import.meta.url), "utf8"));

// The wait line and thinking block time themselves from the clock; the snapshots were recorded at this one.
const realNow = Date.now;
Date.now = () => 1_000_000;

const rendered = cases(ui as never, { stopShortcut: "Ctrl+." });

test("every fixture has a snapshot and every snapshot a fixture", () => {
  assert.deepEqual(Object.keys(rendered).sort(), Object.keys(snapshots).sort());
});

for (const [name, element] of Object.entries(rendered)) {
  test(`${name} renders the markup it had before the move`, () => {
    assert.equal(renderToStaticMarkup(element), snapshots[name]);
  });
}

test("the wait line names a model by its alias when it has one", () => {
  const html = renderToStaticMarkup(
    createElement(ui.WaitLine, { view: { text: "Waiting", since: 0, model: "llamacpp:Qwen3-4B", action: null }, stopShortcut: "Ctrl+.", modelAliases: new Map([["llamacpp:Qwen3-4B", "Qwen 3 (4B)"]]) }),
  );
  assert.match(html, /title="Qwen 3 \(4B\) \(llamacpp:Qwen3-4B\)"/);
});

const markdown = (text: string, skipHtml = false) => renderToStaticMarkup(createElement(ui.Markdown, { skipHtml, children: text }));

test("markdown renders its syntax", () => {
  assert.equal(markdown("**bold** and ~~gone~~"), "<p><strong>bold</strong> and <del>gone</del></p>");
  assert.match(markdown("| a |\n| - |\n| 1 |"), /<table>/);
});

test("markdown shows a <script> as escaped text", () => {
  const html = markdown("<script>alert(1)</script>");
  assert.ok(!html.includes("<script"));
  assert.equal(html, "&lt;script&gt;alert(1)&lt;/script&gt;");
});

test("markdown shows an <img onerror> as escaped text", () => {
  const html = markdown('before <img src=x onerror="alert(1)"> after');
  assert.ok(!html.includes("<img"));
  assert.match(html, /&lt;img src=x onerror=&quot;alert\(1\)&quot;&gt;/);
});

test("markdown keeps javascript: out of links and drops HTML when asked", () => {
  assert.ok(!/href="javascript:/i.test(markdown("[x](javascript:alert(1))")));
  assert.ok(!markdown("a <b>b</b>", true).includes("&lt;b&gt;"));
});

test.after(() => {
  Date.now = realNow;
});

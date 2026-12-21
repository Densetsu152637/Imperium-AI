// The link classifier (src/shared/links.ts): what a link in a Markdown file or other content the app
// did not write may do. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { classifyLink, normaliseAddress } from "../src/shared/links.ts";

test("an anchor stays in the document", () => {
  assert.deepEqual(classifyLink("#install"), { kind: "anchor", fragment: "install" });
  assert.deepEqual(classifyLink("  #install "), { kind: "anchor", fragment: "install" });
});

test("a relative path opens in the editor, in or out of the folders (the caller resolves it)", () => {
  assert.deepEqual(classifyLink("./guide.md"), { kind: "relative", path: "./guide.md", fragment: "" });
  assert.deepEqual(classifyLink("docs/guide.md#setup"), { kind: "relative", path: "docs/guide.md", fragment: "setup" });
  assert.deepEqual(classifyLink("../../other/notes.md?x=1"), { kind: "relative", path: "../../other/notes.md", fragment: "" });
  // A scheme-less network path is not a file.
  assert.equal(classifyLink("//evil.example/x").kind, "blocked");
});

test("web addresses leave only through the confirmation, exactly as parsed", () => {
  assert.deepEqual(classifyLink("https://example.com/a?b=1#c"), { kind: "external", link: { href: "https://example.com/a?b=1#c", scheme: "https:", host: "example.com" } });
  assert.deepEqual(classifyLink("HTTP://Example.COM"), { kind: "external", link: { href: "http://example.com/", scheme: "http:", host: "example.com" } });
  // Mail links do not open: the native opener takes only http and https.
  const mail = classifyLink("mailto:someone@example.com");
  assert.equal(mail.kind, "blocked");
  assert.match(mail.kind === "blocked" ? mail.reason : "", /Mail links do not open/);
  // An international host is shown and opened in punycode.
  const idn = classifyLink("https://bücher.example/kaufen");
  assert.equal(idn.kind, "external");
  assert.equal(idn.kind === "external" && idn.link.host, "xn--bcher-kva.example");
  assert.equal(idn.kind === "external" && idn.link.href, "https://xn--bcher-kva.example/kaufen");
  // A look-alike Cyrillic host is not shown as the Latin name.
  const lookalike = classifyLink("https://аpple.com/");
  assert.equal(lookalike.kind === "external" && lookalike.link.host.startsWith("xn--"), true);
});

test("script, data, file and unknown schemes never open, however they are spelled", () => {
  const blocked = [
    "javascript:alert(1)",
    "JaVaScRiPt:alert(1)",
    " javascript:alert(1)",
    "java\tscript:alert(1)",
    "java\nscript:alert(1)",
    "\u0001javascript:alert(1)",
    "javascript\u0000:alert(1)",
    "vbscript:msgbox(1)",
    "VBScript:msgbox(1)",
    "data:text/html,<script>alert(1)</script>",
    "DATA:image/png;base64,AAAA",
    "file:///etc/passwd",
    "ftp://example.com/",
    "irc://example.com/",
    "chrome://settings",
    "",
    "   ",
  ];
  for (const address of blocked) {
    const result = classifyLink(address);
    assert.equal(result.kind, "blocked", JSON.stringify(address));
    assert.ok(result.kind === "blocked" && result.reason.length > 0);
  }
});

test("entities are decoded by the Markdown parser before the classifier sees them", async () => {
  // `&#106;avascript:` in a Markdown link reaches the classifier as `javascript:`.
  const { unified } = await import("unified");
  const remarkParse = (await import("remark-parse")).default;
  const tree = unified().use(remarkParse).parse("[x](&#106;ava&#x73;cript&colon;alert(1)) [y](JaVaScRiPt&#58;alert(1))");
  const urls: string[] = [];
  const walk = (node: { type: string; url?: string; children?: unknown[] }) => {
    if (node.type === "link" && node.url !== undefined) urls.push(node.url);
    for (const child of node.children ?? []) walk(child as never);
  };
  walk(tree as never);
  assert.equal(urls.length, 2);
  for (const url of urls) assert.equal(classifyLink(url).kind, "blocked", url);
});

test("normalising drops tabs and line breaks and trims controls, as the URL parser does", () => {
  assert.equal(normaliseAddress(" \u0000java\tscr\nipt:x \u001f"), "javascript:x");
});

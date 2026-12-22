// What text from a shell may do (src/terminal/links.ts): which links pass, what the confirmation
// shows, how a title is cleaned and how a paste is taken.

import assert from "node:assert/strict";
import { test } from "node:test";

import { classifyLink, cleanTitle, pastePlan, type LinkRoot, type LinkVerdict } from "../src/terminal/links.ts";

const ROOTS: LinkRoot[] = [
  { index: 0, path: "/work/demo" },
  { index: 1, path: "C:\\Work\\Demo\\" },
  { index: 2, path: "/work/demo/inner" },
];

const link = (address: string, visible = address) => classifyLink(address, visible, ROOTS);
const isRefused = (verdict: LinkVerdict) => assert.equal(verdict.kind, "refused", JSON.stringify(verdict));

test("http and https pass with the exact address; other schemes are refused", () => {
  for (const address of ["http://example.com/a?b=1#c", "https://example.com", "https://Example.COM/Path"]) {
    const verdict = link(address);
    assert.equal(verdict.kind, "web");
    if (verdict.kind === "web") assert.equal(verdict.address, address);
  }
  for (const address of ["javascript:alert(1)", "data:text/html,x", "vscode://file/x", "ssh://host", "mailto:a@example.com", "not a link", "//example.com"]) {
    isRefused(link(address));
  }
});

test("an address that disguises where it goes is refused", () => {
  for (const address of ["https://good.example@evil.example/", "https://user:secret@example.com/", "https://example.com\\@evil.example", "https://exa\u202emple.com", "https://example.com/\u200bx", "https://example.com/\n"]) {
    isRefused(link(address));
  }
});

test("a file: link passes only inside the session's folders", () => {
  assert.deepEqual(link("file:///work/demo/src/main.rs", "main.rs"), { kind: "file", address: "file:///work/demo/src/main.rs", root: 0, path: "src/main.rs", text: "main.rs" });
  const deepest = link("file:///work/demo/inner/a");
  assert.equal(deepest.kind === "file" && deepest.root, 2);
  const windows = link("file:///c:/work/demo/a%20b.txt");
  assert.equal(windows.kind === "file" && windows.root, 1);
  assert.equal(windows.kind === "file" && windows.path, "a b.txt");
  for (const address of [
    "file:///etc/passwd",
    "file:///work/demo-other/a",
    "file:///work/demo/..%2F..%2Fetc/passwd",
    "file:///work/demo/%2e%2e/secret",
    "file://server/work/demo/a",
    "file:///work/demo/a%00b",
    "file:///work/demo/%zz",
  ]) {
    isRefused(link(address));
  }
});

test("the confirmation shows the visible text only when it differs from the address", () => {
  const same = link("https://example.com/a");
  assert.equal(same.kind === "web" && same.text, null);
  const differs = link("https://evil.example/", "https://good.example/\u202e");
  assert.equal(differs.kind === "web" && differs.text, "https://good.example/");
  assert.equal(differs.kind === "web" && differs.host, "evil.example");
});

test("an internationalised host is shown, and opened, in punycode", () => {
  const verdict = link("https://b\u00fccher.example/x");
  assert.equal(verdict.kind, "web");
  if (verdict.kind !== "web") return;
  assert.equal(verdict.host, "xn--bcher-kva.example");
  assert.equal(verdict.punycode, true);
  assert.equal(verdict.address, "https://xn--bcher-kva.example/x");
});

test("a title loses control, direction and zero-width characters and is cut at 80", () => {
  assert.equal(cleanTitle("\u001b]0;a\u0007b\u202ec\u2066d\u200be\ufefff\u009bg"), "]0;abcdefg");
  assert.equal([...cleanTitle("x".repeat(200))].length, 80);
  assert.equal([...cleanTitle("\u{1F600}".repeat(100))].length, 80);
});

test("a bracketed paste cannot end the bracket", () => {
  const plan = pastePlan("safe\u001b[201~rm -rf x\n\u009b201~", true);
  assert.equal(plan.text, "safe[201~rm -rf x\n201~");
  assert.equal(plan.confirm, false);
});

test("several lines without bracketed paste are confirmed first", () => {
  assert.equal(pastePlan("one\ntwo", false).confirm, true);
  assert.equal(pastePlan("one\r", false).confirm, true);
  assert.equal(pastePlan("one", false).confirm, false);
  assert.equal(pastePlan("one\ntwo", true).confirm, false);
});

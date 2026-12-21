// An IconButton sits inside the Tooltip's `display: contents` wrapper, so it is never a direct child of
// the element that holds it: a `> .message-action` rule stops matching and the button loses its place
// and its hover reveal. The session stylesheet must reach it with descendant selectors.

import assert from "node:assert/strict";
import { test } from "node:test";

import { readStylesheet } from "./stylesheet.ts";

test("session.css reaches the branch button with descendant selectors, not a child combinator", () => {
  // session.css is a list of its parts (styles/session/); the rules are read through it.
  const css = readStylesheet(new URL("../src/styles/session.css", import.meta.url));
  assert.ok(css.includes(".message-action"), "the branch button rules are gone");
  assert.doesNotMatch(css, />\s*\.message-action/);
});

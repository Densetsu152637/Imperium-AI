// Comments on the assistant's replies (src/sessions/comments.ts): the message they build, the
// per-session lists, and where a selection may be commented on. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import {
  commentableMessage,
  composeWithComments,
  createCommentStore,
  EXCERPT_CAP,
  isCommentable,
  quoteExcerpt,
} from "../src/sessions/comments.ts";

const comment = (excerpt: string, text: string, id = 1) => ({ id, excerpt, text });

test("an excerpt is quoted with > before every line, trimmed", () => {
  assert.equal(quoteExcerpt("  one line \n"), "> one line");
  assert.equal(quoteExcerpt("first\nsecond\r\nthird"), "> first\n> second\n> third");
  assert.equal(quoteExcerpt("a\n\nb"), "> a\n> \n> b");
});

test("an excerpt over the cap is cut and ends in an ellipsis; one at the cap is whole", () => {
  const exact = "x".repeat(EXCERPT_CAP);
  assert.equal(quoteExcerpt(exact), `> ${exact}`);
  const quoted = quoteExcerpt("y".repeat(EXCERPT_CAP + 40));
  assert.equal(quoted, `> ${"y".repeat(EXCERPT_CAP)}…`);
  assert.equal(EXCERPT_CAP, 500);
});

test("the message is each comment in order (quote, then comment), then the composer's text", () => {
  const sent = composeWithComments(
    [comment("alpha\nbeta", "why?", 1), comment("gamma", "  fix this ", 2)],
    "  and then do it\n",
  );
  assert.equal(sent, "> alpha\n> beta\n\nwhy?\n\n> gamma\n\nfix this\n\nand then do it");
});

test("with comments and an empty composer the message is the comments alone", () => {
  assert.equal(composeWithComments([comment("alpha", "why?")], ""), "> alpha\n\nwhy?");
  assert.equal(composeWithComments([comment("alpha", "why?")], "   \n"), "> alpha\n\nwhy?");
});

test("without comments the message is the composer's text unchanged", () => {
  assert.equal(composeWithComments([], "hello"), "hello");
  assert.equal(composeWithComments([], "  "), "");
});

test("comments are added in order and removed by id", () => {
  const store = createCommentStore();
  const first = store.add("s1", "alpha", "one");
  const second = store.add("s1", "beta", " two ");
  assert.deepEqual(store.get("s1").map((c) => [c.excerpt, c.text]), [["alpha", "one"], ["beta", "two"]]);
  assert.notEqual(first.id, second.id);
  store.remove("s1", first.id);
  assert.deepEqual(store.get("s1").map((c) => c.text), ["two"]);
  store.remove("s1", 999);
  assert.equal(store.get("s1").length, 1);
});

test("each session has its own list, and an untouched list is the same array", () => {
  const store = createCommentStore();
  store.add("s1", "alpha", "one");
  assert.equal(store.get("s2").length, 0);
  assert.equal(store.get("s2"), store.get("s3"), "empty lists are shared, so a subscriber sees no change");
  assert.equal(store.get("s1"), store.get("s1"));
  store.add("s2", "beta", "two");
  assert.deepEqual(store.get("s1").map((c) => c.text), ["one"]);
  assert.deepEqual(store.get("s2").map((c) => c.text), ["two"]);
});

test("dropping a sent list leaves a comment added meanwhile", () => {
  const store = createCommentStore();
  const a = store.add("s1", "alpha", "one");
  const b = store.add("s1", "beta", "two");
  const late = store.add("s1", "gamma", "three");
  store.drop("s1", [a.id, b.id]);
  assert.deepEqual(store.get("s1"), [late]);
});

test("a subscriber hears each change and not after it stops", () => {
  const store = createCommentStore();
  let heard = 0;
  const stop = store.subscribe(() => heard++);
  const c = store.add("s1", "alpha", "one");
  store.remove("s1", c.id);
  store.remove("s1", c.id);
  assert.equal(heard, 2);
  stop();
  store.add("s1", "alpha", "one");
  assert.equal(heard, 2);
});

test("a selection inside one assistant message offers the button; any other does not", () => {
  assert.equal(commentableMessage("m3", "m3", "some words"), "m3");
  assert.equal(commentableMessage("m3", "m4", "across two messages"), null);
  assert.equal(commentableMessage(null, null, "a user message or tool output"), null);
  assert.equal(commentableMessage("m3", null, "ends outside"), null);
  assert.equal(commentableMessage(null, "m3", "starts outside"), null);
  assert.equal(commentableMessage("m3", "m3", "  \n "), null);
});

test("a blank comment is not accepted", () => {
  assert.equal(isCommentable("  "), false);
  assert.equal(isCommentable(" why "), true);
});

import { test } from "node:test";
import assert from "node:assert/strict";
import { canSend, restoreAfterFailure, shouldClearDraft } from "../src/panels/composerSend.ts";

test("shouldClearDraft should clear draft when send returns true", () => {
  assert.equal(shouldClearDraft(true), true);
});

test("shouldClearDraft should preserve draft when send returns false", () => {
  assert.equal(shouldClearDraft(false), false);
});

test("shouldClearDraft should clear draft when send returns undefined (pending)", () => {
  assert.equal(shouldClearDraft(undefined), true);
});

test("canSend should allow sending when ready and online", () => {
  assert.equal(canSend(true, false), true);
});

test("canSend should not allow sending when ready but offline", () => {
  assert.equal(canSend(true, true), false);
});

test("canSend should not allow sending when not ready but online", () => {
  assert.equal(canSend(false, false), false);
});

test("canSend should not allow sending when not ready and offline", () => {
  assert.equal(canSend(false, true), false);
});
test("restoreAfterFailure gives the message back into an empty box of the same session", () => {
  assert.equal(restoreAfterFailure("", "hello", true), "hello");
  assert.deepEqual(restoreAfterFailure([], ["chip"], true), ["chip"]);
});

test("restoreAfterFailure keeps text typed while the send was in flight", () => {
  assert.equal(restoreAfterFailure("new text", "hello", true), "new text");
});

test("restoreAfterFailure never moves a message into another session", () => {
  assert.equal(restoreAfterFailure("", "hello", false), "");
  assert.deepEqual(restoreAfterFailure([], ["chip"], false), []);
});

test("the Send tooltip names the key Settings → Chat chose (S-03)", async () => {
  const { sendKeyLabel } = await import("../src/panels/composerSend.ts");
  assert.equal(sendKeyLabel("enter"), "Enter");
  assert.equal(sendKeyLabel("mod-enter"), "Ctrl+Enter");
});

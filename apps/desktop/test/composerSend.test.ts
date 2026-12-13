import { test } from "node:test";
import assert from "node:assert/strict";
import { shouldClearDraft, canSend } from "../src/panels/composerSend.ts";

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
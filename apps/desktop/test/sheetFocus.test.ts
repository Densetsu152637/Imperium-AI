// Where focus goes back to when a sheet closes (src/layout/sheetFocus.ts): its opener, kept across
// a sheet opened from inside another, and never a hidden control. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { sheetOpener, sheetReturn } from "../src/layout/sheetFocus.ts";

type Control = { name: string; shown: boolean };
const shown = (control: Control) => control.shown;
const link: Control = { name: "a link in the transcript", shown: true };
const showDiff: Control = { name: "Show diff, in the Files sheet that was replaced", shown: false };
const trigger: Control = { name: "the sidebar button", shown: true };
const app: Control = { name: "the app root", shown: true };

test("a sheet's opener is its trigger, else what had focus when it was asked for", () => {
  assert.equal(sheetOpener(trigger, link, shown, null), trigger);
  assert.equal(sheetOpener(null, link, shown, null), link);
  assert.equal(sheetOpener(undefined, null, shown, null), null);
});

test("a sheet opened from inside another keeps the first opener: the control in the replaced sheet is hidden", () => {
  const first = sheetOpener(null, link, shown, null);
  assert.equal(sheetOpener(null, showDiff, shown, first), link);
  // Nothing had focus (a browser that does not focus a clicked button): the first opener stays too.
  assert.equal(sheetOpener(null, null, shown, first), link);
  // A control still on screen (a More panels entry in the title bar) becomes the opener.
  assert.equal(sheetOpener(null, trigger, shown, first), trigger);
});

test("closing returns focus to the opener while it is on screen, else to the app root, never nowhere", () => {
  assert.equal(sheetReturn(link, shown, app), link);
  assert.equal(sheetReturn(showDiff, shown, app), app);
  assert.equal(sheetReturn(null, shown, app), app);
});

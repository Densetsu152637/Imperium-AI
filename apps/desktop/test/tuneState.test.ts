// The tuning line of a local model's row: whether it is tuned, when, by how much, and the button.
// The component is rendered to markup; the loader compiles its JSX (there is no DOM here).

import assert from "node:assert/strict";
import { register } from "node:module";
import { test } from "node:test";

import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

register("../../../packages/ui/test/tsx-hooks.mjs", import.meta.url);
const { TuneState } = await import("../src/models/local/TuneState.tsx");

const tuned = { model: "m", tuned_at: "2026-03-12T12:00:00Z", gain_percent: 18.4 };
const render = (props: Partial<Parameters<typeof TuneState>[0]>) =>
  renderToStaticMarkup(createElement(TuneState, { name: "m", tuned: undefined, run: undefined, inUse: true, disabled: false, onTune: () => {}, onCancel: () => {}, ...props }));

test("an untuned model offers to tune it", () => {
  const html = render({});
  assert.match(html, /Not tuned/);
  assert.match(html, />Tune<\/button>/);
});

test("a tuned model says when and how much faster, and offers to tune it again", () => {
  const html = render({ tuned });
  assert.ok(html.includes(`Tuned ${new Date(tuned.tuned_at).toLocaleDateString()} · 18% faster`), html);
  assert.match(html, />Re-tune<\/button>/);
  assert.match(render({ tuned, inUse: false }), /tuned settings are off/);
  assert.match(render({ tuned: { ...tuned, gain_percent: 0 } }), /no faster/);
});

test("a running search shows its step and can be cancelled, and a failed one says why", () => {
  const run = { run_id: "tune-1", model: "m", state: "running", step: "configuration 4", trials: 4, message: null };
  const running = render({ run });
  assert.match(running, /Tuning: configuration 4/);
  assert.match(running, />Cancel<\/button>/);
  assert.doesNotMatch(running, />Tune<\/button>/);
  assert.match(render({ run: { ...run, state: "failed", step: null, message: "no room" } }), /Tuning failed: no room/);
});

// What an approval card says of a harness's own tools before the user answers
// (src/sessions/toolEffects.ts, drawn by the Approvals panel). Run with `pnpm test`.

import assert from "node:assert/strict";
import { register } from "node:module";
import { test } from "node:test";

import type { HarnessesCheckParams, HarnessesCheckResult, HarnessInfo, HarnessTool } from "@imperium/protocol";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { effectsReader, effectWords, toolEffects, type ToolEffects } from "../src/sessions/toolEffects.ts";

// Node strips types but does not compile JSX: the shared components' own hook does.
register("../../../packages/ui/test/tsx-hooks.mjs", import.meta.url);
const { ApprovalsPanel } = await import("../src/panels/ApprovalsPanel.tsx");

const harness: HarnessInfo = { name: "user:tooled", closure_hash: "aaa" };
const note: HarnessTool = { name: "ratio__tooled__note", description: "Keeps a line.", effects: ["tools.call_tool"], named_tools: ["write_file"] };
const echo: HarnessTool = { name: "ratio__tooled__echo", description: "", effects: [], named_tools: [] };

const checked = (changes: Partial<HarnessesCheckResult> = {}): HarnessesCheckResult => ({
  ok: true,
  harness,
  has_turn: true,
  effects: ["tools.call_tool", "model.chat"],
  tools: [note, echo],
  diagnostics: null,
  notices: [],
  ...changes,
});

const approval = { id: 1, kind: "tool", summary: "write_file in session s1: write notes.txt", requested_at: "2026-01-01T00:00:00Z" };

const panel = (effects?: ToolEffects): string =>
  renderToStaticMarkup(createElement(ApprovalsPanel, { approvals: [approval], onRespond: () => {}, onDismiss: () => {}, effectsOf: () => effects }));

test("the card says what each tool can do, above its buttons", () => {
  const html = panel(toolEffects(harness, "ask", checked()));
  assert.match(html, /<strong>ratio__tooled__note<\/strong> can run write_file and any other tool the session allows/);
  assert.match(html, /<strong>ratio__tooled__echo<\/strong> can only compute/);
  assert.match(html, /permission mode: Ask every time/);
  assert.ok(html.indexOf("ratio__tooled__echo") < html.indexOf("<button"), html);
});

test("a harness that changed or does not read is said to be unknown, never harmless", () => {
  const changed = panel(toolEffects(harness, "ask", checked({ harness: { ...harness, closure_hash: "bbb" } })));
  assert.match(changed, /is not known: user:tooled changed since this session started/);
  assert.doesNotMatch(changed, /ratio__tooled__note/);
  assert.match(panel(toolEffects(harness, "ask", checked({ ok: false, harness: null, tools: [] }))), /is not known: user:tooled could not be read/);
});

test("a harness without tools, and a request of no harness session, add nothing to the card", () => {
  const plain = panel();
  assert.equal(panel(toolEffects(harness, "ask", checked({ tools: [] }))), plain);
  assert.equal(plain.includes("approval-card-scope"), false);
  assert.ok(plain.includes("Allow") && plain.includes("Deny"));
});

test("effects are read once per closure and authority", async () => {
  const asked: HarnessesCheckParams[] = [];
  const read = effectsReader((params) => {
    asked.push(params);
    return Promise.resolve(checked());
  });
  const session = { session_id: "s1", harness, permission_mode: "ask" } as const;
  const first = await read(session);
  assert.equal(await read({ ...session, session_id: "s2" }), first);
  assert.deepEqual(asked, [{ harness: "user:tooled", test: false, session_id: "s1" }]);
  const wider = await read({ ...session, permission_mode: "full" });
  assert.notEqual(wider?.key, first?.key);
  assert.equal(asked.length, 2);
  // Another closure under the same name: what the first could do is not shown for it.
  const other = await read({ ...session, harness: { ...harness, closure_hash: "ccc" } });
  assert.equal(other?.kind, "unknown");
  assert.equal(asked.length, 3);
});

test("a failed check is unknown and asked again; the native loop is not asked about", async () => {
  const answers = [Promise.reject(new Error("away")), Promise.resolve(checked())];
  const read = effectsReader(() => answers.shift() ?? Promise.reject(new Error("asked too often")));
  const session = { session_id: "s1", harness, permission_mode: "ask" } as const;
  assert.equal((await read(session))?.kind, "unknown");
  assert.equal((await read(session))?.kind, "known");
  assert.equal(await read({ ...session, harness: { name: "native" } }), null);
});

test("effects are put in words, and one with no words is named", () => {
  const words = effectWords({ ...note, effects: ["model.chat", "tools.read_file", "tools.refuse", "weather.set"], named_tools: [] });
  assert.deepEqual(words, ["run read_file", "call models", "weather.set"]);
  assert.deepEqual(effectWords({ ...note, named_tools: [] }), ["run any tool the session allows"]);
});

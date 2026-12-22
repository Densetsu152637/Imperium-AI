// An agent's model in the Agents section: the select in its form (the composer's model list, a
// keyboard-reachable listbox button under the "Model" label) and the effective model on its row.
// Rendered to markup, without a window; the .tsx module is compiled by the UI package's loader.

import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import type { LocalModelRow, ModelRow } from "@imperium/protocol";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { AgentModelBadge, AgentModelField, agentModelOptions, effectiveModelLabel } = await import("../src/panels/agents/AgentModel.tsx");

const row = (id: string, spec: string, alias: string | null = null): ModelRow =>
  ({ id, spec, alias, enabled: true, endpoint_configured: true, location: "cloud", tier: "standard" }) as unknown as ModelRow;

const choices = {
  models: [row("fast", "fake:fast"), row("deep", "fake:deep", "Deep thinker")],
  local: [] as LocalModelRow[],
  defaultModel: "fast",
  sessionModels: { s1: "fake:deep" },
};

test("the form offers the default first, then the composer's models", () => {
  const options = agentModelOptions(choices, "");
  assert.deepEqual(options.map((option) => option.value), ["", "fake:fast", "fake:deep"]);
  assert.equal(options[0]?.label, "Default model (fast)");
  // A saved table id or alias shows as the model it names; an unknown name stays listed.
  assert.equal(agentModelOptions(choices, "Deep thinker").length, 3);
  assert.ok(agentModelOptions(choices, "gone:model").some((option) => option.value === "gone:model"));
});

test("the model select is a labelled listbox button, reachable by keyboard", () => {
  const markup = renderToStaticMarkup(createElement(AgentModelField, { value: "deep", choices, onChange: () => {} }));
  const id = /<label class="field-label" for="([^"]+)">Model<\/label>/.exec(markup)?.[1];
  assert.ok(id, markup);
  const button = /<button[^>]*>/.exec(markup)?.[0] ?? "";
  assert.ok(button.includes(`id="${id}"`), markup);
  assert.match(button, /type="button"/);
  assert.match(button, /aria-haspopup="listbox"/);
  assert.doesNotMatch(button, /tabindex="-1"|disabled/);
  assert.match(markup, /Deep thinker/);
});

test("the row shows the effective model", () => {
  const label = (model: string | undefined, session_id: string | null) => effectiveModelLabel(choices, { model, session_id });
  assert.equal(label("deep", null), "Deep thinker");
  // A running session's model wins over the agent's choice (a switch in the session footer).
  assert.equal(label("fake:fast", "s1"), "Deep thinker");
  // An agent that could not start runs nothing: its choice, not its old session's model.
  assert.equal(effectiveModelLabel(choices, { model: "fake:fast", session_id: "s1", start_error: "no key" }), "fast");
  // No session model listed: the choice.
  assert.equal(label("fake:fast", "s2"), "fast");
  // No choice of its own: what its session was switched to, else the default.
  assert.equal(label(undefined, "s1"), "Deep thinker");
  assert.equal(label(undefined, "s2"), "Default model (fast)");
  const markup = renderToStaticMarkup(createElement(AgentModelBadge, { agent: { model: "deep", session_id: null }, choices }));
  assert.match(markup, /Deep thinker/);
});

// A local model row's "Make default" (models/local/MakeDefault.tsx and overview.ts): rendered to
// static markup and pressed through its element tree, against a stubbed daemon.

import "../../../packages/ui/test/register.mjs";

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { createElement, isValidElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { defaultBlocked, flaggedClassifier, makeDefault, type Call, type FlaggedClassifier } from "../src/models/local/overview.ts";

const { sessionDefault } = await import("../src/models/localModels.ts");
const { MakeDefault, DefaultBlockedRow } = await import("../src/models/local/MakeDefault.tsx");

const FLAG = 'the file name says "abliterated"';
const SPEC = "llamacpp:tiny";
const row = (over: { problem?: string; refusals_removed?: string } = {}) => ({ problem: null, ...over });

/** A daemon that keeps a default model and the classifier setting, and records its calls. */
function daemon({ flagged = null as string | null, table = [] as { id: string; spec: string }[] } = {}) {
  const state = { default_model: null as string | null, calls: [] as string[] };
  const call: Call = async <T,>(method: string, params?: unknown) => {
    state.calls.push(method);
    if (method === "config.describe") return { entries: [{ key: "permissions.auto.flagged_model", value: flagged }] } as T;
    if (method === "models.list") return { models: table } as T;
    if (method === "models.use") {
      state.default_model = (params as { model: string }).model;
      return { default: state.default_model } as T;
    }
    throw new Error(`unexpected ${method}`);
  };
  return { state, calls: { call, asUser: call } };
}

type Props = Parameters<typeof MakeDefault>[0];
const props = (over: Partial<Props> = {}): Props => ({ isDefault: false, name: "tiny", reason: null, reasonId: "why", ownReason: false, onMake: () => {}, ...over });
const markup = (over: Partial<Props> = {}) => renderToStaticMarkup(createElement(MakeDefault, props(over)));

/** The rendered button's click handler (the component keeps no state, so it can be called). */
function press(over: Partial<Props>): void {
  const find = (node: ReactNode): (() => void) | null => {
    if (Array.isArray(node)) return node.map(find).find(Boolean) ?? null;
    if (!isValidElement<{ children?: ReactNode; onClick?: () => void }>(node)) return null;
    return node.type === "button" ? (node.props.onClick ?? null) : find(node.props.children);
  };
  const click = find(MakeDefault(props(over)));
  assert.ok(click, "the row has a button");
  click();
}

test("Make default sets the default through the daemon and the row then marks it", async () => {
  const stub = daemon();
  const shown = () => markup({ isDefault: stub.state.default_model === SPEC });
  assert.match(shown(), /<button[^>]*>Make default<\/button>/);
  let done: Promise<string | null> | null = null;
  press({ onMake: () => void (done = makeDefault(stub.calls, row(), SPEC)) });
  assert.equal(await done, null);
  assert.deepEqual(stub.state.calls, ["models.use"]);
  assert.match(shown(), /class="muted default-mark"/);
  assert.doesNotMatch(shown(), /<button/);
  // The page lists the models again after the call, with no reload.
  const page = readFileSync(new URL("../src/models/local/LocalOverview.tsx", import.meta.url), "utf8");
  assert.match(page, /failure === null \? onChanged\(\) : setError\(failure\)/);
  assert.match(page, /<MakeDefault isDefault=\{isDefault\}/);
});

test("a refused call is returned as its message", async () => {
  const refuse: Call = async () => {
    throw new Error("turned off");
  };
  assert.equal(await makeDefault({ call: refuse, asUser: refuse }, row(), SPEC), "turned off");
});

test("a model with a pre-flight problem is disabled, with the problem as the reason", async () => {
  const problem = "needs llama.cpp b12969";
  const reason = defaultBlocked(row({ problem }), SPEC, null, { kind: "pending" });
  assert.equal(reason, problem);
  assert.match(markup({ reason }), /aria-disabled="true" aria-describedby="why"/);
  assert.match(renderToStaticMarkup(createElement(DefaultBlockedRow, { id: "why", reason: problem })), /id="why">needs llama\.cpp b12969</);
  press({ reason, onMake: () => assert.fail("a disabled action did something") });
  const stub = daemon();
  assert.equal(await makeDefault(stub.calls, row({ problem }), SPEC), problem);
  assert.deepEqual(stub.state.calls, []);
});

test("a flagged model that would become the auto-mode classifier is disabled, with the reason", async () => {
  const flagged = row({ refusals_removed: FLAG });
  for (const [named, table] of [
    [SPEC, []],
    ["mine", [{ id: "mine", spec: SPEC }]],
  ] as const) {
    const stub = daemon({ flagged: named, table: [...table] });
    const reason = defaultBlocked(flagged, SPEC, null, await flaggedClassifier(stub.calls.call));
    assert.match(reason ?? "", /would become the auto-mode classifier/);
    assert.match(markup({ reason }), /aria-disabled="true"/);
    assert.equal(await makeDefault(stub.calls, flagged, SPEC), reason);
    assert.equal(stub.state.default_model, null);
  }
});

test("a flagged model the settings do not name as classifier can be made the default", async () => {
  for (const named of [null, "llamacpp:other"]) {
    const stub = daemon({ flagged: named });
    assert.equal(await makeDefault(stub.calls, row({ refusals_removed: FLAG }), SPEC), null);
    assert.equal(stub.state.default_model, SPEC);
  }
});

test("a flagged model stays disabled while the classifier setting is unread or unreadable", async () => {
  const fail: Call = async () => {
    throw new Error("gone");
  };
  const unreadable = await flaggedClassifier(fail);
  const absent = await flaggedClassifier(async <T,>() => ({ entries: [] }) as T);
  for (const classifier of [{ kind: "pending" }, unreadable, absent] as FlaggedClassifier[]) {
    assert.match(defaultBlocked(row({ refusals_removed: FLAG }), SPEC, null, classifier) ?? "", /classifier setting/);
    assert.equal(defaultBlocked(row(), SPEC, null, classifier), null, "an unflagged model does not wait for it");
  }
});

test("the action is a named button that stays focusable while disabled", () => {
  assert.match(markup(), /<button type="button" class="small" aria-label="Make default: tiny">Make default<\/button>/);
  const off = markup({ reason: "Off: switched off", ownReason: true });
  assert.doesNotMatch(off, / disabled=/, "a disabled button leaves the Tab order");
  assert.match(off, /aria-describedby="why"/);
  assert.match(off, /<span id="why" class="visually-hidden">Off: switched off<\/span>/);
});

test("a default llama.cpp cannot run stays marked as default, with the reason, and is not preselected", () => {
  const problem = "needs llama.cpp b12969";
  const markup = renderToStaticMarkup(
    createElement(MakeDefault, { isDefault: true, name: "tiny", reason: problem, reasonId: "why", ownReason: false, onMake: () => {} }),
  );
  assert.match(markup, /Default/);
  assert.doesNotMatch(markup, /<button/);
  // The row keeps its default badge and says the problem under it.
  const overview = readFileSync(new URL("../src/models/local/LocalOverview.tsx", import.meta.url), "utf8");
  assert.match(overview, /\{isDefault && <Badge tone="ok">default<\/Badge>\}/);
  assert.match(overview, /const blockedRow = row\.problem \?\?/);

  const listing = (notice?: string) => ({ default_model: SPEC, default_notice: notice }) as never;
  assert.equal(sessionDefault(listing("it cannot run")), null);
  assert.equal(sessionDefault(listing()), SPEC);
  assert.equal(sessionDefault(null), undefined);
});

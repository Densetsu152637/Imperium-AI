// The install dialog of Settings → Mods (src/settings/modInstall.ts): it shows what the daemon
// found at the source (id, source, staged hash, requested contribution points), installs exactly
// that content through the app's own connection, and trusting a mod goes through the daemon's
// install, whose operating-system confirmation can refuse it. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import {
  TRUST_NOT_GRANTED,
  inspectMod,
  installMod,
  installParams,
  installedSummary,
  previewFacts,
  sourceParams,
  type Caller,
  type ModPreview,
} from "../src/settings/modInstall.ts";

const HASH = "12".repeat(32);

const preview = (extra: Partial<ModPreview> = {}): ModPreview => ({
  id: "counter",
  name: "Counter",
  version: "1.0.0",
  permissions: ["storage"],
  panels: [{ id: "main", title: "Count" }],
  commands: [{ id: "reset", title: "Reset the count" }],
  main_context: true,
  sha256: HASH,
  location: "https://example.com/counter.git",
  revision: "0123456789abcdef0123",
  installed: null,
  added_permissions: ["storage"],
  removed_permissions: [],
  ...extra,
});

/** A caller that records its calls and answers with `answer` (or throws it). */
function caller(answer: (method: string, params: unknown) => unknown) {
  const calls: [string, unknown][] = [];
  const client: Caller = {
    call: async <Result,>(method: string, params?: unknown) => {
      calls.push([method, params]);
      return answer(method, params) as Result;
    },
  };
  return { client, calls };
}

test("the dialog shows the id, the source, the staged hash and every contribution point the mod requests", () => {
  const facts = Object.fromEntries(previewFacts(preview()).map((fact) => [fact.label, fact.value]));
  assert.equal(facts.Mod, "Counter (counter) 1.0.0");
  assert.equal(facts.Source, "https://example.com/counter.git at 0123456789ab");
  assert.equal(facts.Content, `sha256:${HASH}`);
  assert.match(facts.Permissions, /^storage: keep its own settings$/);
  assert.equal(facts.Panels, "Count");
  assert.equal(facts.Commands, "Reset the count");
  assert.match(facts.Window, /asks to run in the app's own window/);

  const update = previewFacts(
    preview({
      main_context: false,
      commands: [],
      permissions: ["storage", "pets:read"],
      added_permissions: ["pets:read"],
      removed_permissions: ["sessions:read"],
      installed: { version: "0.9.0", permissions: ["storage", "sessions:read"], sha256: "ff".repeat(32) },
    }),
  );
  const shown = Object.fromEntries(update.map((fact) => [fact.label, fact.value]));
  assert.match(shown.Installed, /0\.9\.0; the code changed/);
  assert.match(shown.Permissions, /\+ pets:read/);
  assert.match(shown.Permissions, /- sessions:read/);
  assert.equal(shown.Commands, "none");
  assert.match(shown.Window, /sandboxed frame/);
});

test("inspecting asks the daemon about the trimmed source and installs nothing", async () => {
  const { client, calls } = caller(() => preview());
  assert.equal(sourceParams({ source: "  " }), null);
  await assert.rejects(inspectMod(client, { source: " " }));
  const shown = await inspectMod(client, { source: " https://example.com/counter.git ", revision: " ", path: "mods/counter" });
  assert.equal(shown.sha256, HASH);
  assert.deepEqual(calls, [["mods.inspect", { source: "https://example.com/counter.git", path: "mods/counter" }]]);
});

test("installing sends exactly the shown content, and trust only for a mod that asks", async () => {
  const source = { source: "https://example.com/counter.git" };
  assert.deepEqual(installParams(source, preview(), false), {
    source: "https://example.com/counter.git",
    sha256: HASH,
    permissions: ["storage"],
    replace: false,
    interactive: true,
    trusted: false,
  });
  assert.equal(installParams(source, preview(), true).trusted, true);
  assert.equal(installParams(source, preview({ main_context: false }), true).trusted, false);
  assert.equal(installParams(source, preview({ installed: { version: "0.9.0", permissions: [] } }), false).replace, true);

  const { client, calls } = caller(() => ({ id: "counter", version: "1.0.0", sha256: HASH, interactive: true, trusted: true, notes: [] }));
  const outcome = await installMod(client, source, preview(), true);
  assert.equal(outcome.kind, "installed");
  assert.equal(calls[0][0], "mods.install");
  assert.equal((calls[0][1] as { trusted: boolean }).trusted, true);
  if (outcome.kind === "installed") assert.match(installedSummary(preview(), outcome.result), /runs in the app's own window/);
});

test("a refused confirmation installs nothing and leaves the choice of the sandbox to the person", async () => {
  const source = { source: "https://example.com/counter.git" };
  const { client, calls } = caller(() => {
    throw new Error(`${TRUST_NOT_GRANTED}: the confirmation was cancelled`);
  });
  const outcome = await installMod(client, source, preview(), true);
  assert.deepEqual(outcome, { kind: "trust-refused", reason: `${TRUST_NOT_GRANTED}: the confirmation was cancelled` });
  assert.equal(calls.length, 1, "it does not fall back to a sandboxed install by itself");

  const failing = caller(() => {
    throw new Error("the source no longer has the content that was approved");
  });
  const failed = await installMod(failing.client, source, preview(), false);
  assert.equal(failed.kind, "failed");

  const off = installedSummary(preview(), { id: "counter", version: "1.0.0", sha256: HASH, interactive: false, trusted: false, notes: ["a note"] });
  assert.match(off, /runs in its sandbox/);
  assert.match(off, /stays off/);
  assert.match(off, /a note$/);
});

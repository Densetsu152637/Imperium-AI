// Trusted mods in the app's own window (src/mods/mainContext.ts): only a mod that asked, was
// trusted for these files and is on is loaded there, and only after the daemon vouched for it again
// at load for exactly the listed hash; it then runs with the app's data, renders its panels and
// answers its palette commands. Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { ModInfo } from "@imperium/protocol";

import { createMainContext, loadMainMod, PanelHosts, startMainMod, type HostMessage, type LoaderDeps, type MainHost } from "../src/mods/mainContext.ts";
import { ModCommands } from "../src/mods/modCommands.ts";

const HASH = "ab".repeat(32);

function mod(id: string, extra: Partial<ModInfo> = {}): ModInfo {
  return {
    id,
    name: id,
    version: "1.0.0",
    permissions: ["storage"],
    panels: [{ id: "main", title: "Main", slot: null }],
    bundled: false,
    source: "export default 1;",
    installed_from: null,
    opt_in: false,
    modified: false,
    main_context: true,
    trusted: true,
    commands: [{ id: "reset", title: "Reset" }],
    sha256: HASH,
    ...extra,
  };
}

type Global = { __imperiumDefine?: (definition: unknown) => void };

/** A loader that records what it was asked and imports a module that calls `defineMod` with `definition`. */
function loader(definition: unknown, verify: LoaderDeps["verify"] = async (id, sha256) => `trusted/${id}/${sha256}.js`) {
  const verified: [string, string][] = [];
  const imported: string[] = [];
  const deps: LoaderDeps = {
    verify: (id, sha256) => {
      verified.push([id, sha256]);
      return verify(id, sha256);
    },
    importModule: async (path) => {
      imported.push(path);
      (globalThis as Global).__imperiumDefine?.(definition);
      return {};
    },
  };
  return { deps, verified, imported };
}

test("an untrusted, sandboxed, modified or switched-off mod is not loaded in the main window", async () => {
  for (const [candidate, enabled] of [
    [mod("untrusted-a", { trusted: false }), true],
    [mod("untrusted-b", { main_context: false }), true],
    [mod("untrusted-c", { modified: true }), true],
    [mod("untrusted-d"), false],
  ] as const) {
    const { deps, verified, imported } = loader({ id: candidate.id, activate() {} });
    assert.equal(await loadMainMod(candidate, enabled, deps), null, candidate.id);
    // The daemon is not even asked, and nothing is imported: it keeps its sandboxed frames.
    assert.deepEqual(verified, []);
    assert.deepEqual(imported, []);
  }
});

test("a mod the daemon refuses at load, or a hash mismatch, is refused and never imported", async () => {
  // The daemon refuses: its files changed, the record was forged and the prompt refused, ...
  const refused = loader({ id: "refused", activate() {} }, async () => {
    throw new Error("trust was not granted: the files of refused changed since the user trusted them");
  });
  const outcome = await loadMainMod(mod("refused"), true, refused.deps);
  assert.ok(outcome && !outcome.ok);
  assert.match(outcome.reason, /trust was not granted/);
  assert.deepEqual(refused.imported, []);

  // The module served is for another hash than the one listed.
  const other = loader({ id: "other-hash", activate() {} }, async (id) => `trusted/${id}/${"cd".repeat(32)}.js`);
  const mismatch = await loadMainMod(mod("other-hash"), true, other.deps);
  assert.ok(mismatch && !mismatch.ok);
  assert.match(mismatch.reason, /not the content listed/);
  assert.deepEqual(other.imported, []);

  // No hash listed: the daemon is not asked.
  const none = loader({ id: "no-hash", activate() {} });
  const unlisted = await loadMainMod(mod("no-hash", { sha256: null }), true, none.deps);
  assert.ok(unlisted && !unlisted.ok);
  assert.deepEqual(none.verified, []);
});

test("the daemon is asked about exactly the listed id and hash, and the module must define that mod", async () => {
  const ok = loader({ id: "checked", activate() {} });
  const loaded = await loadMainMod(mod("checked", { sha256: HASH.toUpperCase() }), true, ok.deps);
  assert.ok(loaded?.ok);
  assert.deepEqual(ok.verified, [["checked", HASH]]);
  assert.deepEqual(ok.imported, [`trusted/checked/${HASH}.js`]);
  // The define hook is put back after the import.
  assert.equal((globalThis as Global).__imperiumDefine, undefined);

  const impostor = loader({ id: "someone-else", activate() {} });
  const wrong = await loadMainMod(mod("impostor"), true, impostor.deps);
  assert.ok(wrong && !wrong.ok);
  assert.match(wrong.reason, /defines someone-else/);

  const empty = loader(undefined);
  const nothing = await loadMainMod(mod("empty"), true, empty.deps);
  assert.ok(nothing && !nothing.ok);
  assert.match(nothing.reason, /defines no mod/);
});

test("a loaded mod is checked again at every load, though its module is imported once", async () => {
  const first = loader({ id: "twice", activate() {} });
  assert.ok((await loadMainMod(mod("twice"), true, first.deps))?.ok);
  const again = loader({ id: "twice", activate() {} }, async () => {
    throw new Error("trust was not granted: cancelled");
  });
  const second = await loadMainMod(mod("twice"), true, again.deps);
  assert.ok(second && !second.ok, "a refusal at the next load wins over the cached module");
  assert.equal(again.verified.length, 1);
  assert.deepEqual(again.imported, []);
});

/** A host that records renders and requests, and lets the test push messages. */
function fakeHost() {
  const rendered: [string, unknown][] = [];
  const requests: [string, Record<string, unknown>][] = [];
  const listeners = new Set<(message: HostMessage) => void>();
  const host: MainHost = {
    subscribe: (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    request: async (method, params) => {
      requests.push([method, params]);
      return method === "sessions.list" ? [] : undefined;
    },
    render: (panelId, content) => rendered.push([panelId, content]),
  };
  const push = (message: HostMessage) => listeners.forEach((listener) => listener(message));
  return { host, rendered, requests, push, listeners };
}

test("a started mod renders its own panels, reads through the host, and answers its commands until stopped", async () => {
  const commands = new ModCommands();
  const { host, rendered, requests, push, listeners } = fakeHost();
  let resets = 0;
  const seen: unknown[] = [];
  const definition = {
    id: "runner",
    activate(ctx: ReturnType<typeof createMainContext>["ctx"]) {
      ctx.panel("main").render("<p>hello</p>");
      ctx.panel("someone-elses").render("<p>no</p>");
      ctx.commands.onRun("reset", () => resets++);
      ctx.sessions.subscribe((event) => seen.push(event));
      void ctx.storage.set("count", 1);
      assert.equal(ctx.behaviours.load().ok, false);
    },
  };
  const started = startMainMod(mod("runner"), definition, host, commands);
  assert.deepEqual(started.load, { state: "running" });
  assert.deepEqual(rendered, [["main", "<p>hello</p>"]]);
  assert.deepEqual(requests, [["storage.set", { key: "count", value: 1 }]]);
  push({ kind: "session", payload: { sessionId: "s" } });
  assert.deepEqual(seen, [{ sessionId: "s" }]);
  assert.ok(commands.isLive("runner"));
  assert.equal(commands.run("runner", "reset"), 1);
  assert.equal(resets, 1);

  started.stop();
  assert.equal(commands.isLive("runner"), false);
  assert.equal(commands.run("runner", "reset"), 0);
  assert.equal(listeners.size, 0, "its subscriptions end with it");
});

test("a mod that throws while starting is refused and leaves nothing running", () => {
  const commands = new ModCommands();
  const { host, listeners } = fakeHost();
  const started = startMainMod(
    mod("broken"),
    {
      id: "broken",
      activate(ctx) {
        ctx.commands.onRun("reset", () => {});
        throw new Error("boom");
      },
    },
    host,
    commands,
  );
  assert.equal(started.load.state, "refused");
  assert.equal(commands.isLive("broken"), false);
  assert.equal(commands.run("broken", "reset"), 0);
  assert.equal(listeners.size, 0);
});

test("panel content waits for the panel's element and follows it", () => {
  const hosts = new PanelHosts();
  const element = { innerHTML: "", replaceChildren() {} };
  hosts.render("m", "p", "<b>early</b>");
  const release = hosts.mount("m", "p", element);
  assert.equal(element.innerHTML, "<b>early</b>");
  hosts.render("m", "p", "<b>later</b>");
  assert.equal(element.innerHTML, "<b>later</b>");
  release();
  hosts.render("m", "p", "<b>gone</b>");
  assert.equal(element.innerHTML, "<b>later</b>");
  hosts.forget("m");
  const next = { innerHTML: "", replaceChildren() {} };
  hosts.mount("m", "p", next);
  assert.equal(next.innerHTML, "");
});

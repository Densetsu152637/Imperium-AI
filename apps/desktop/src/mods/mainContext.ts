// Trusted mods in the app's own window (docs/06-extensibility.md, "Trusted main-context mods").
// A mod runs here instead of in its sandboxed frames only when `mayRunInMainContext` holds (it asks
// to, the daemon lists it as trusted for these files, and it is on) and the daemon vouches for it
// again at load: the app's `mod_load_trusted` command asks the daemon (`mods.load_trusted`), which
// checks the approval record and the folder's hash once more and raises the operating system's
// prompt once per run of the daemon, and only then serves the module, at a path for exactly that
// hash. Anything else stays sandboxed, as before; a trusted mod the daemon refuses at load does not
// run at all (neither here nor in a frame) until the list changes, and Settings → Mods says why.
//
// The module runs as code of the app. Its context has the same methods as a frame's, answered
// directly instead of over postMessage, and `commands.onRun`; behaviours stay in frames (the
// window's policy has no `wasm-unsafe-eval`). A main-context mod's entry must be self-contained: an
// `import` of `@imperium/mod-sdk` by name does not resolve in the app's window, so bundle the SDK
// into it (its `defineMod` behaves the same). Pure, so it runs under node's test runner
// (test/mainContext.test.ts); MainContextHost.tsx wires it to the app.

import type { ModInfo } from "@imperium/protocol";

import { mayRunInMainContext } from "../settings/modTrust.ts";
import { modCommands, type ModCommands } from "./modCommands.ts";
import { cell } from "../shared/cell.ts";

/** Where a trusted mod stands in this window. */
export type MainLoad = { state: "loading" } | { state: "running" } | { state: "refused"; reason: string };

/** A mod's definition, as `defineMod` makes it (packages/mod-sdk). */
export type MainModDefinition = { id: string; activate(ctx: MainContext): void };

/** What loading needs from the app, injected so a test can stand in for each. */
export type LoaderDeps = {
  /**
   * Has the daemon check the mod at load (the app's `mod_load_trusted` command) and answers the
   * path the module is served at, `trusted/<id>/<sha256>.js`; rejects when the daemon refuses.
   */
  verify(id: string, sha256: string): Promise<string>;
  /** Imports the module served at `path` (a dynamic import of the protocol's URL). */
  importModule(path: string): Promise<{ default?: unknown }>;
};

/** A message for the mod, as a frame would get it (`session`, `telemetry:call.completed`, `sessions.changed`). */
export type HostMessage = { kind: string; payload: unknown };

/** What the app gives a main-context mod: the same data a frame gets, without the postMessage. */
export type MainHost = {
  /** Every message the mod's permissions allow, as it happens; returns how to stop. */
  subscribe(listener: (message: HostMessage) => void): () => void;
  /** A frame's request (`sessions.list`, `pets.strip`, `storage.set`, ...), with the same permission check. */
  request(method: string, params: Record<string, unknown>): Promise<unknown>;
  /** Renders into one of the mod's panels in this window. */
  render(panelId: string, content: string | Node): void;
};

/** The context `activate` gets in the app's window (the SDK's `ModContext`). */
export type MainContext = ReturnType<typeof createMainContext>["ctx"];

const UNAVAILABLE = "behaviours run only in a mod's sandboxed frame";

/**
 * The context for a main-context mod, and how to stop what it subscribed to (turning the mod off).
 * `panelId` is the mod's first panel, for code written for a frame.
 */
export function createMainContext(mod: Pick<ModInfo, "id" | "permissions" | "panels">, host: MainHost, commands: ModCommands = modCommands) {
  const stops: (() => void)[] = [];
  const listeners = new Map<string, ((payload: unknown) => void)[]>();
  stops.push(
    host.subscribe((message) => {
      for (const listener of listeners.get(message.kind) ?? []) {
        try {
          listener(message.payload);
        } catch (error) {
          console.error(error);
        }
      }
    }),
  );
  const on = (kind: string, listener: (payload: unknown) => void) => listeners.set(kind, [...(listeners.get(kind) ?? []), listener]);
  const request = (method: string, params: Record<string, unknown> = {}) => host.request(method, params);
  const panelIds = new Set(mod.panels.map((panel) => panel.id));
  const ctx = {
    panelId: mod.panels[0]?.id ?? "",
    permissions: [...mod.permissions],
    telemetry: { subscribe: (kind: string, listener: (call: unknown) => void) => on(`telemetry:${kind}`, listener) },
    sessions: {
      subscribe: (listener: (event: unknown) => void) => on("session", listener),
      list: () => request("sessions.list"),
      selected: () => request("sessions.selected"),
      select: (sessionId: string) => request("sessions.select", { sessionId }),
      onChange: (listener: (sessions: unknown, selected: unknown) => void) =>
        on("sessions.changed", (change) => {
          const { sessions, selected } = (change ?? {}) as { sessions?: unknown; selected?: unknown };
          listener(sessions, selected);
        }),
    },
    pets: {
      list: () => request("pets.list"),
      strip: (petId: string, animation: string) => request("pets.strip", { petId, animation }),
    },
    storage: {
      get: (key: string) => request("storage.get", { key }),
      set: (key: string, value: unknown) => request("storage.set", { key, value }).then(() => undefined),
    },
    behaviours: {
      load: () => ({ ok: false as const, error: UNAVAILABLE }),
      limits: {},
      animations: [] as string[],
      shots: [] as string[],
    },
    commands: {
      /** Runs `handler` when the person picks this mod's command `id` in the command palette. */
      onRun: (id: string, handler: () => void) => {
        stops.push(commands.on(mod.id, id, handler));
      },
    },
    /** Renders into one of the mod's own panels; other ids are ignored. */
    panel: (id: string) => ({
      render: (content: string | Node) => {
        if (panelIds.has(id)) host.render(id, content);
      },
    }),
  };
  return {
    ctx,
    stop: () => {
      stops.splice(0).forEach((stop) => stop());
      listeners.clear();
    },
  };
}

type Global = { __imperiumDefine?: (definition: unknown) => void };

/** Definitions already imported, by id and hash: a module evaluates once per window. */
const definitions = new Map<string, MainModDefinition>();
/** Imports run one at a time, so each `defineMod` is credited to the module being imported. */
const importing = cell<Promise<unknown>>(Promise.resolve());

const isDefinition = (value: unknown): value is MainModDefinition =>
  typeof value === "object" && value !== null && typeof (value as { activate?: unknown }).activate === "function";

/** What a load came to: the definition to activate, a refusal, or `null` (the mod stays sandboxed). */
export type Loaded = { ok: true; definition: MainModDefinition } | { ok: false; reason: string } | null;

/**
 * Loads mod `mod` into the app's window if it may run there: `null` when it may not (it stays in
 * its sandboxed frames), a refusal when the daemon does not vouch for it at load, when the module
 * it serves is for another hash, or when the module does not define this mod.
 */
export async function loadMainMod(mod: ModInfo, enabled: boolean, deps: LoaderDeps): Promise<Loaded> {
  if (!mayRunInMainContext(mod, enabled)) return null;
  const sha256 = mod.sha256?.toLowerCase();
  if (!sha256 || !/^[0-9a-f]{64}$/.test(sha256)) return { ok: false, reason: "the daemon listed no approved content hash for it" };
  const cached = definitions.get(`${mod.id}\n${sha256}`);
  let path: string;
  try {
    path = await deps.verify(mod.id, sha256);
  } catch (error) {
    return { ok: false, reason: error instanceof Error ? error.message : String(error) };
  }
  if (path !== `trusted/${mod.id}/${sha256}.js`) {
    return { ok: false, reason: `the content checked at load is not the content listed (${sha256.slice(0, 12)})` };
  }
  if (cached) return { ok: true, definition: cached };
  const run = importing.get().then(async () => {
    const global = globalThis as Global;
    const previous = global.__imperiumDefine;
    let defined: unknown = undefined;
    global.__imperiumDefine = (definition) => {
      defined ??= definition;
    };
    try {
      const module = await deps.importModule(path);
      return defined ?? module.default;
    } finally {
      global.__imperiumDefine = previous;
    }
  });
  importing.set(run.catch(() => undefined));
  let definition: unknown;
  try {
    definition = await run;
  } catch (error) {
    return { ok: false, reason: `its module could not be loaded: ${error instanceof Error ? error.message : String(error)}` };
  }
  if (!isDefinition(definition)) return { ok: false, reason: "its module defines no mod (call defineMod, bundled into the module)" };
  if (definition.id !== mod.id) return { ok: false, reason: `its module defines ${String(definition.id)}, not ${mod.id}` };
  definitions.set(`${mod.id}\n${sha256}`, definition);
  return { ok: true, definition };
}

/**
 * Starts a loaded mod: activates it with a context on `host` and marks it as able to answer its
 * commands. Returns its standing and how to stop it (its subscriptions and commands; code it
 * started otherwise, such as a timer, runs until the window reloads).
 */
export function startMainMod(
  mod: Pick<ModInfo, "id" | "permissions" | "panels">,
  definition: MainModDefinition,
  host: MainHost,
  commands: ModCommands = modCommands,
): { load: MainLoad; stop: () => void } {
  const { ctx, stop } = createMainContext(mod, host, commands);
  const detach = commands.attach(mod.id);
  const stopAll = () => {
    detach();
    stop();
  };
  try {
    definition.activate(ctx);
  } catch (error) {
    stopAll();
    return { load: { state: "refused", reason: `it failed to start: ${error instanceof Error ? error.message : String(error)}` }, stop: () => {} };
  }
  return { load: { state: "running" }, stop: stopAll };
}

type Target = { innerHTML: string; replaceChildren(...nodes: Node[]): void };

/** Where a main-context mod's panels render: each panel's element while it is on screen, and the last content for one that is not. */
export class PanelHosts {
  private targets = new Map<string, Target>();
  private last = new Map<string, string | Node>();

  private static key = (modId: string, panelId: string) => `${modId}\n${panelId}`;

  /** A panel's element appeared: it shows the last content rendered for it. Returns how to let it go. */
  mount(modId: string, panelId: string, target: Target): () => void {
    const name = PanelHosts.key(modId, panelId);
    this.targets.set(name, target);
    const content = this.last.get(name);
    if (content !== undefined) PanelHosts.put(target, content);
    return () => {
      if (this.targets.get(name) === target) this.targets.delete(name);
    };
  }

  render(modId: string, panelId: string, content: string | Node): void {
    const name = PanelHosts.key(modId, panelId);
    this.last.set(name, content);
    const target = this.targets.get(name);
    if (target) PanelHosts.put(target, content);
  }

  /** Forgets a mod's content (it was turned off). */
  forget(modId: string): void {
    for (const name of [...this.last.keys()]) if (name.startsWith(`${modId}\n`)) this.last.delete(name);
  }

  private static put(target: Target, content: string | Node): void {
    if (typeof content === "string") target.innerHTML = content;
    else target.replaceChildren(content);
  }
}

/** The app's panel hosts (one per window). */
export const panelHosts = new PanelHosts();

/** Each mod's standing in this window, for Settings → Mods (a new object each time it changes). */
const loads = cell<Readonly<Record<string, MainLoad>>>({});
const loadListeners = new Set<() => void>();

export const getMainLoads = (): Readonly<Record<string, MainLoad>> => loads.get();

export function setMainLoad(modId: string, load: MainLoad | null): void {
  const next = { ...loads.get() };
  if (load) next[modId] = load;
  else delete next[modId];
  loads.set(next);
  loadListeners.forEach((listener) => listener());
}

export function subscribeMainLoads(listener: () => void): () => void {
  loadListeners.add(listener);
  return () => loadListeners.delete(listener);
}

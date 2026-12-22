// Runs one UI mod panel in a sandboxed frame. The frame has an opaque origin (no
// allow-same-origin), so the mod cannot reach this window, the daemon token, or other mods;
// it receives only the events its permissions allow, through postMessage, and asks for the rest
// with request/response messages that this file checks against those permissions. In the desktop
// app the frame loads a page from the `imperium-mod` protocol (src-tauri/src/mod_frames.rs) and
// is handed its document once that page says it is ready, since the app's content security
// policy would block a `srcdoc` frame's scripts; in a plain browser it uses `srcdoc`.

import { convertFileSrc } from "@tauri-apps/api/core";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { prefersReducedMotion } from "../settings/settings";

import type { PetPackage } from "@imperium/mod-sdk";
import type { ModInfo, PetListResult, PetStripResult, SessionEventParams } from "@imperium/protocol";

import type { DaemonClient } from "@imperium/client";
import { insideTauri } from "../daemon/connection";
import { getDoc, setDoc } from "../shared/store";
import behaviourSource from "./behaviour.js?raw";
import { Gate } from "./clientGate";
import { recordFault } from "./faults";
import { createFrameHandshake } from "./frameHandshake";
import { modCommands } from "./modCommands";
import { GESTURE_PORT, requestBridge } from "./requestBridge";
import { recordGesture, selectSession, userIsActing, type ModHost } from "./selectRequest";

type Listener = (params: SessionEventParams) => void;

/** Session events fanned out to mod frames. */
export class ModBus {
  private listeners = new Set<Listener>();

  emit(params: SessionEventParams): void {
    this.listeners.forEach((listener) => listener(params));
  }

  subscribe(listener: Listener): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }
}

// What `import { defineMod } from "@imperium/mod-sdk"` resolves to inside a frame; it matches
// packages/mod-sdk, so bundled and unbundled mods behave the same.
const SDK = "export function defineMod(definition) { globalThis.__imperiumDefine?.(definition); return definition; }";

// What `import ... from "@imperium/behaviour"` resolves to inside a frame: the WebAssembly behaviour
// host (behaviour.js), which runs where the module runs, in the frame. The frame page's policy allows
// `wasm-unsafe-eval` for it (src-tauri/src/mod_frames.rs); the frame stays sandboxed.
const BEHAVIOUR_START = `import { createHost } from "@imperium/behaviour";
globalThis.__imperiumBehaviours = createHost({ report: (info) => { globalThis.__imperiumRequest("behaviours.report", info).catch(() => {}); } });`;

// Receives events from the app, asks it for data, and builds the context `activate` gets.
// Requests are `{ kind: "request", id, method, params }`; the app answers with
// `{ kind: "response", id, result }` or `{ kind: "response", id, error }`.
const BRIDGE = `
const config = __CONFIG__;
const listeners = {};
const on = (kind, listener) => { (listeners[kind] ||= []).push(listener); };
const waiting = new Map();
__REQUEST__
globalThis.__imperiumRequest = request;
window.addEventListener("message", (message) => {
  if (message.source !== window.parent || !message.data) return;
  if (message.data.kind === "response") {
    const pending = waiting.get(message.data.id);
    if (!pending) return;
    waiting.delete(message.data.id);
    if ("error" in message.data) pending.reject(new Error(message.data.error));
    else pending.resolve(message.data.result);
    return;
  }
  for (const listener of listeners[message.data.kind] || []) {
    try { listener(message.data.payload); } catch (error) { console.error(error); }
  }
});
globalThis.__imperiumDefine = (definition) => {
  const ctx = {
    panelId: config.panelId,
    permissions: config.permissions,
    telemetry: { subscribe: (kind, listener) => on("telemetry:" + kind, listener) },
    sessions: {
      subscribe: (listener) => on("session", listener),
      list: () => request("sessions.list"),
      selected: () => request("sessions.selected"),
      select: (sessionId) => request("sessions.select", { sessionId }),
      onChange: (listener) => on("sessions.changed", (change) => listener(change.sessions, change.selected)),
    },
    pets: {
      list: () => request("pets.list"),
      strip: (petId, animation) => request("pets.strip", { petId, animation }),
    },
    behaviours: globalThis.__imperiumBehaviours ?? {
      load: () => ({ ok: false, error: "behaviours are unavailable here" }),
      limits: {}, animations: [], shots: [],
    },
    storage: {
      get: (key) => request("storage.get", { key }),
      set: (key, value) => request("storage.set", { key, value }),
    },
    commands: { onRun: (id, handler) => on("command:" + id, () => handler()) },
    panel: (id) => ({
      render: (content) => {
        if (id !== config.panelId) return;
        // A string is markup the mod itself wrote, set in the mod's own sandboxed frame (no
        // same-origin, no network): it runs with no privilege the mod's code does not already have.
        if (typeof content === "string") document.body.innerHTML = content;
        else document.body.replaceChildren(content);
      },
    }),
  };
  try { definition.activate(ctx); } catch (error) { document.body.textContent = "This mod failed to start: " + error; }
};
document.currentScript?.remove();
`;

/** CSS custom properties the frame inherits from the app's theme. */
const THEME_TOKENS = ["--bg", "--panel", "--fg", "--muted", "--border", "--accent", "--ok", "--danger", "--space", "--radius"];

/**
 * The app's theme as `dark` or `light`, for the frame's `color-scheme`: native controls (selects,
 * checkboxes, scrollbars) then match the app, not the operating system. Read from the root's
 * resolved `color-scheme` (packages/ui styles/tokens.css sets it with the theme), else from `data-theme`. Fixed when
 * the frame is built, like the tokens.
 */
function frameScheme(): "dark" | "light" {
  const root = document.documentElement;
  const declared = getComputedStyle(root).colorScheme;
  const light = declared.includes("light");
  if (light !== declared.includes("dark")) return light ? "light" : "dark";
  return root.dataset.theme === "light" ? "light" : "dark";
}

function themeCss(): string {
  const style = getComputedStyle(document.documentElement);
  const tokens = THEME_TOKENS.map((token) => `${token}: ${style.getPropertyValue(token)};`).join(" ");
  // The app sets its typeface on the body, not the root.
  const text = getComputedStyle(document.body);
  return `:root { ${tokens} color-scheme: ${frameScheme()}; }
body { margin: 0; padding: var(--space, 8px); background: transparent; color: var(--fg); font: ${text.fontSize} ${text.fontFamily}; }
button, input, select, textarea { font: inherit; }`;
}

const escapeScript = (text: string) => text.replace(/<\/script/gi, "<\\/script");

function frameDocument(mod: ModInfo, panelId: string, token: string): string {
  const sdk = `data:text/javascript;base64,${btoa(SDK)}`;
  const behaviour = `data:text/javascript;base64,${btoa(behaviourSource)}`;
  const config = JSON.stringify({ panelId, permissions: mod.permissions }).replace(/</g, "\\u003c");
  return `<!doctype html><html${prefersReducedMotion() ? ' class="reduce-motion"' : ""}><head><meta charset="utf-8"><style>${themeCss()}</style>
<script type="importmap">${JSON.stringify({ imports: { "@imperium/mod-sdk": sdk, "@imperium/behaviour": behaviour } })}</script>
<script>${escapeScript(BRIDGE.replace("__REQUEST__", () => requestBridge(token)).replace("__CONFIG__", () => config))}</script>
<script type="module">${BEHAVIOUR_START}</script>
</head><body></body><script type="module">${escapeScript(mod.source)}</script></html>`;
}

/** The messages a mod may receive for one session event, given its permissions. */
export function messagesFor(mod: ModInfo, { session_id, agent_id, event }: SessionEventParams) {
  const messages: { kind: string; payload: unknown }[] = [];
  if (mod.permissions.includes("sessions:read")) {
    messages.push({ kind: "session", payload: { sessionId: session_id, agentId: agent_id, event } });
  }
  if (mod.permissions.includes("telemetry:read") && event.type === "model_call_completed") {
    messages.push({
      kind: "telemetry:call.completed",
      payload: {
        sessionId: session_id,
        agentId: agent_id,
        model: event.model,
        promptTokens: event.usage.prompt_tokens,
        completionTokens: event.usage.completion_tokens,
        cachedTokens: event.usage.cached_tokens,
        durationMs: event.duration_ms,
        tokensPerSec: event.tokens_per_sec,
        costUsd: event.cost_usd,
      },
    });
  }
  return messages;
}

/** What a frame may ask for, and the permission each request needs. */
export const REQUEST_PERMISSION: Record<string, string> = {
  "sessions.list": "sessions:read",
  "sessions.selected": "sessions:read",
  "sessions.select": "sessions:select",
  "pets.list": "pets:read",
  "pets.strip": "pets:read",
  "storage.get": "storage",
  "storage.set": "storage",
};

/** How long a request waits for the app to connect to imperiumd before it fails. */
const CONNECT_WAIT_MS = 30_000;
const MAX_KEY_LENGTH = 128;
const MAX_STORAGE_BYTES = 256 * 1024;
/** Sessions are pushed to a frame at most this often. */
const PUSH_INTERVAL_MS = 250;

type ModStorage = Record<string, Record<string, unknown>>;

/** What a mod has stored, by key (own properties only, so a key like `__proto__` is just a key). */
export const storedFor = (modId: string): Record<string, unknown> => getDoc<ModStorage>("mods")?.[modId] ?? {};

export function storageSet(modId: string, params: Record<string, unknown>): void {
  const { key, value } = params;
  if (typeof key !== "string" || key.length === 0 || key.length > MAX_KEY_LENGTH) {
    throw new Error(`a storage key is a string of 1-${MAX_KEY_LENGTH} characters`);
  }
  const next = { ...storedFor(modId) };
  if (value === undefined) {
    delete next[key];
  } else {
    const text = JSON.stringify(value);
    if (text === undefined) throw new Error("the value is not JSON");
    next[key] = JSON.parse(text);
  }
  if (new TextEncoder().encode(JSON.stringify(next)).length > MAX_STORAGE_BYTES) {
    throw new Error("a mod may store at most 256 KiB");
  }
  setDoc<ModStorage>("mods", { ...getDoc<ModStorage>("mods"), [modId]: next });
}

/** Strips by pet and animation; pet packages do not change while the app runs. */
const stripCache = new Map<string, string>();

export async function petStrip(client: DaemonClient, params: Record<string, unknown>): Promise<string> {
  const { petId, animation } = params;
  if (typeof petId !== "string" || typeof animation !== "string") throw new Error("pets.strip needs a pet id and an animation");
  const cached = stripCache.get(`${petId}\n${animation}`);
  if (cached) return cached;
  const { png_base64 } = await client.call<PetStripResult>("pet.strip", { pet_id: petId, animation });
  const url = `data:image/png;base64,${png_base64}`;
  stripCache.set(`${petId}\n${animation}`, url);
  return url;
}

export async function petList(client: DaemonClient): Promise<PetPackage[]> {
  const { pets } = await client.call<PetListResult>("pet.list");
  return pets.map((pet) => ({
    id: pet.id,
    displayName: pet.display_name,
    description: pet.description,
    author: pet.author,
    license: pet.license,
    cellWidth: pet.cell_width,
    cellHeight: pet.cell_height,
    petJson: pet.pet_json,
    drawn: pet.drawn,
  }));
}

/** The page frames load in the desktop app, or null to use `srcdoc`. */
const framePage = (): string | null => (insideTauri() ? convertFileSrc("frame.html", "imperium-mod") : null);

export type { ModHost };

export function ModFrame({ mod, panelId, bus, host }: { mod: ModInfo; panelId: string; bus: ModBus; host: ModHost }) {
  const frame = useRef<HTMLIFrameElement>(null);
  // The token is new with each document; only the bridge of that document knows it.
  const [document, token] = useMemo(() => {
    const secret = crypto.randomUUID();
    return [frameDocument(mod, panelId, secret), secret] as const;
  }, [mod, panelId]);
  const port = useRef<MessagePort | null>(null);
  const handle = useRef<(data: unknown, viaPort: boolean) => void>(() => undefined);
  const latest = useRef(host);
  latest.current = host;
  // A frame can start before the app has connected; its daemon requests wait for the client.
  const [gate] = useState(() => new Gate<DaemonClient>());
  useEffect(() => gate.set(host.client), [gate, host.client]);
  const page = useMemo(framePage, []);

  const [handshake] = useState(createFrameHandshake);

  // The frame says it is ready, and offers its port, exactly once and as soon as it runs. Both
  // listeners are layout effects, so they are there in the same task that puts the frame (or its new
  // document) in the page; a plain effect runs in a later task, which WebKit's frames can beat.

  // Hands the frame page its document when it says it is ready (desktop app only), once: the
  // document holds the token, and a later "ready" could only be mod code asking for it.
  useLayoutEffect(() => {
    if (!page) return;
    const onMessage = (message: MessageEvent) => {
      const target = frame.current?.contentWindow;
      if (!target || message.source !== target || message.origin !== "null") return;
      if ((message.data as { kind?: unknown } | null)?.kind !== "imperium.frame-ready") return;
      if (handshake.takeDocument(target, token)) target.postMessage({ kind: "imperium.frame", html: document }, "*");
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [page, document, token, handshake]);

  // Requests from the frame. Only its own window is believed, and only for what it was granted.
  useLayoutEffect(() => {
    handle.current = (raw, viaPort) => {
      const target = frame.current?.contentWindow;
      const data = raw as { kind?: unknown; id?: unknown; method?: unknown; params?: unknown } | null;
      if (!target) return;
      if (viaPort && data?.kind === "gesture") return recordGesture(mod.id);
      if (data?.kind !== "request" || typeof data.id !== "number" || typeof data.method !== "string") return;
      const { id, method } = data;
      const params = (typeof data.params === "object" && data.params !== null ? data.params : {}) as Record<string, unknown>;
      const reply = (body: { result: unknown } | { error: string }) => target.postMessage({ kind: "response", id, ...body }, "*");
      // A behaviour that was refused or stopped is reported by its frame; that needs no permission.
      if (method === "behaviours.report") {
        const fault = recordFault(mod.id, params);
        if (fault) console.warn(`[mod ${mod.id}] behaviour ${fault.name} (${fault.phase}): ${fault.reason}`);
        return reply({ result: null });
      }
      const needs = Object.hasOwn(REQUEST_PERMISSION, method) ? REQUEST_PERMISSION[method] : undefined;
      if (!needs) return reply({ error: `unknown method ${method}` });
      if (!mod.permissions.includes(needs)) return reply({ error: `${method} needs the ${needs} permission` });
      const { sessions, selected } = latest.current;
      const daemon = () => gate.get(CONNECT_WAIT_MS, "not connected to imperiumd");
      const run = async (): Promise<unknown> => {
        switch (method) {
          case "sessions.list":
            return sessions;
          case "sessions.selected":
            return selected;
          case "sessions.select":
            // Only over the private port, and only while the user is at this very frame.
            return selectSession(latest.current, params, mod.id, viaPort && userIsActing() && window.document.activeElement === frame.current);
          case "pets.list":
            return petList(await daemon());
          case "pets.strip":
            return petStrip(await daemon(), params);
          case "storage.get":
            return typeof params.key === "string" && Object.hasOwn(storedFor(mod.id), params.key)
              ? storedFor(mod.id)[params.key]
              : undefined;
          default:
            storageSet(mod.id, params);
            return undefined;
        }
      };
      run().then(
        (result) => reply({ result }),
        (error: unknown) => reply({ error: error instanceof Error ? error.message : String(error) }),
      );
    };
    const onMessage = (message: MessageEvent) => {
      const target = frame.current?.contentWindow;
      // The frame's origin is opaque ("null"), so the sending window is what identifies it.
      if (!target || message.source !== target || message.origin !== "null") return;
      const data = message.data as { kind?: unknown; token?: unknown } | null;
      const offered = data?.kind === GESTURE_PORT ? message.ports[0] : undefined;
      if (offered) {
        if (!handshake.takePort(target, token, data?.token, offered)) return;
        port.current?.close();
        port.current = offered;
        offered.onmessage = (event) => handle.current(event.data, true);
        return;
      }
      handle.current(message.data, false);
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, [mod, token, handshake]);

  // Pushes the sessions and selection when they change, at most every PUSH_INTERVAL_MS and only
  // when the snapshot differs from the last one sent (streaming text changes nothing in it).
  const lastSent = useRef<string | null>(null);
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => {
    if (!mod.permissions.includes("sessions:read")) return;
    const payload = () => JSON.stringify({ sessions: latest.current.sessions, selected: latest.current.selected });
    if (lastSent.current === null) {
      lastSent.current = payload();
      return;
    }
    if (timer.current !== undefined) return;
    timer.current = window.setTimeout(() => {
      timer.current = undefined;
      const text = payload();
      if (text === lastSent.current) return;
      lastSent.current = text;
      frame.current?.contentWindow?.postMessage({ kind: "sessions.changed", payload: JSON.parse(text) }, "*");
    }, PUSH_INTERVAL_MS);
  }, [mod, host.sessions, host.selected]);
  useEffect(
    () => () => {
      window.clearTimeout(timer.current);
      timer.current = undefined;
    },
    [],
  );

  // The mod's palette commands run in this frame too (each of its open panels runs them).
  useEffect(() => {
    const detach = modCommands.attach(mod.id);
    const stops = (mod.commands ?? []).map((command) =>
      modCommands.on(mod.id, command.id, () => frame.current?.contentWindow?.postMessage({ kind: `command:${command.id}`, payload: null }, "*")),
    );
    return () => {
      detach();
      stops.forEach((stop) => stop());
    };
  }, [mod]);

  useEffect(
    () =>
      bus.subscribe((params) => {
        for (const message of messagesFor(mod, params)) {
          // The frame's origin is opaque, so "*" is the only target that reaches it.
          frame.current?.contentWindow?.postMessage(message, "*");
        }
      }),
    [bus, mod],
  );

  return (
    <iframe
      ref={frame}
      className="mod-frame"
      sandbox="allow-scripts"
      // A new document reloads the page, which asks for it again.
      key={page ? document : undefined}
      src={page ?? undefined}
      srcDoc={page ? undefined : document}
      title={`${mod.name}: ${panelId}`}
    />
  );
}

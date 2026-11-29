// The daemon calls it answers only to a process of the user's own on its local socket (pairing,
// the API, connectors, plugin secrets, runtime downloads and the choice of llama-server, a
// model's saved `extra_args`, approvals and permission answers, permission modes and rules, and
// `config.set` of the user-only keys; docs/05-tools-and-isolation.md): the webview's own
// connection is the loopback socket with the token, which a mod's page could open too, so inside
// the desktop app these go through the app's own connection, the `runtime_user_call` command
// (src-tauri/src/runtime_call.rs), which makes only those calls. Anywhere else (a browser
// preview, a test) `callAsUser` makes them as ordinary calls.
//
// The app's own connection is always to the daemon on this computer's local socket. The webview
// may be attached to another (a URL and token typed in), so every call names the daemon the
// webview is attached to (its per-launch token) and the app refuses one that is not the local
// daemon: an approval by number must never answer an unrelated request on another daemon.

import { invoke, isTauri } from "@tauri-apps/api/core";
import type { PermissionSet } from "@imperium/protocol";

import type { DaemonConnection } from "./client";

/** The Tauri command bridge, injected so a test can stand in for it. */
export type Bridge = { inside: boolean; invoke: (command: string, args: Record<string, unknown>) => Promise<unknown> };

/** The daemon client's call. */
export type Caller = { call<Result>(method: string, params?: unknown): Promise<Result> };

/** The real bridge: native inside the desktop app. */
export const appBridge = (): Bridge => ({ inside: isTauri(), invoke });

/** The daemon this window is attached to (set when it connects), named to the app on each call. */
let attached: DaemonConnection | null = null;

/** Records the daemon this window is attached to; `null` when it disconnects. */
export const attachDaemon = (connection: DaemonConnection | null) => {
  attached = connection;
};

/**
 * Makes `method` as the user: through the app's `runtime_user_call` command inside the app, naming
 * the daemon this window is attached to (`daemon`, by default the one `attachDaemon` recorded),
 * else directly.
 */
export async function callAsUser<Result>(
  client: Caller,
  method: string,
  params: unknown,
  bridge: Bridge = appBridge(),
  daemon: string | null = attached?.token ?? null,
): Promise<Result> {
  if (!bridge.inside) return client.call<Result>(method, params);
  if (!daemon) throw new Error("This window is not connected to imperium-core.");
  return (await bridge.invoke("runtime_user_call", { method, params, daemon })) as Result;
}

/** A caller that sends each call through the app's own connection (see `callAsUser`). */
export const userCaller = {
  call: <Result,>(method: string, params: unknown = {}): Promise<Result> => {
    const daemon = attached?.token;
    if (!daemon) return Promise.reject(new Error("This window is not connected to imperium-core."));
    return invoke<Result>("runtime_user_call", { method, params, daemon });
  },
};

/**
 * Whether an environment's own permissions allow more than the user's rules alone (a path grant
 * or an allow rule): starting a session there is the user's own call, made through `userCaller`
 * (imperium-core `rpc/sessions.rs` `widening_permissions`).
 */
export const widensRules = (permissions: PermissionSet | null | undefined): boolean =>
  !!permissions && (permissions.grants.length > 0 || permissions.rules.some((rule) => rule.action === "allow"));

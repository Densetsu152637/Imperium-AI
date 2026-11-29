// The daemon calls it answers only to a process of the user's own on its local socket (pairing,
// the API, connectors, plugin secrets, runtime downloads and the choice of llama-server, a
// model's saved `extra_args`, and `config.set` of the runtime binary keys, `mcp.trusted_projects`
// and the phone, API and terminal settings; docs/05-tools-and-isolation.md): the webview's own
// connection is the loopback socket with the token, which a mod's page could open too, so inside
// the desktop app these go through the app's own connection, the `runtime_user_call` command
// (src-tauri/src/runtime_call.rs), which makes only those calls. Anywhere else (a browser
// preview, a test) `callAsUser` makes them as ordinary calls.

import { invoke, isTauri } from "@tauri-apps/api/core";
import type { PermissionSet } from "@imperium/protocol";

/** The Tauri command bridge, injected so a test can stand in for it. */
export type Bridge = { inside: boolean; invoke: (command: string, args: Record<string, unknown>) => Promise<unknown> };

/** The daemon client's call. */
export type Caller = { call<Result>(method: string, params?: unknown): Promise<Result> };

/** The real bridge: native inside the desktop app. */
export const appBridge = (): Bridge => ({ inside: isTauri(), invoke });

/** Makes `method` as the user: through the app's `runtime_user_call` command inside the app, else directly. */
export async function callAsUser<Result>(client: Caller, method: string, params: unknown, bridge: Bridge = appBridge()): Promise<Result> {
  if (!bridge.inside) return client.call<Result>(method, params);
  return (await bridge.invoke("runtime_user_call", { method, params })) as Result;
}

/** A caller that sends each call through the app's own connection. */
export const userCaller = {
  call: <Result,>(method: string, params: unknown = {}): Promise<Result> =>
    invoke<Result>("runtime_user_call", { method, params }),
};

/**
 * Whether an environment's own permissions allow more than the user's rules alone (a path grant
 * or an allow rule): starting a session there is the user's own call, made through `userCaller`
 * (imperium-core `rpc/sessions.rs` `widening_permissions`).
 */
export const widensRules = (permissions: PermissionSet | null | undefined): boolean =>
  !!permissions && (permissions.grants.length > 0 || permissions.rules.some((rule) => rule.action === "allow"));

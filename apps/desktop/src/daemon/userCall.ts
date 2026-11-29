// The daemon calls it answers only to a process of the user's own on its local socket (pairing,
// the API, connectors, plugin secrets, runtime downloads): the webview's own connection is the
// loopback socket with the token, which a mod's page could open too, so these go through the
// app's own connection, the `runtime_user_call` command (src-tauri/src/runtime_call.rs), which
// makes only those calls.

import { invoke } from "@tauri-apps/api/core";
import type { PermissionSet } from "@imperium/protocol";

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

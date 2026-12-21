// The daemon calls it answers only to a process of the user's own on its local socket (pairing,
// the API, connectors, plugin secrets, runtime downloads and the choice of llama-server, a
// model's saved `extra_args`, approvals and permission answers, permission modes and rules, the
// Worktrees panel's `worktrees.*` calls, `config.set` of the user-only keys, and the `GATED_METHODS`
// below; docs/05-tools-and-isolation.md): the webview's own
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
import type { PermissionSet, SessionSummary } from "@imperium/protocol";

import type { DaemonConnection } from "@imperium/client";
import { cell } from "../shared/cell.ts";

/** The Tauri command bridge, injected so a test can stand in for it. */
export type Bridge = { inside: boolean; invoke: (command: string, args: Record<string, unknown>) => Promise<unknown> };

/** The daemon client's call. */
export type Caller = { call<Result>(method: string, params?: unknown): Promise<Result> };

/** The real bridge: native inside the desktop app. */
export const appBridge = (): Bridge => ({ inside: isTauri(), invoke });

/** The daemon this window is attached to (set when it connects), named to the app on each call. */
const attached = cell<DaemonConnection | null>(null);

/** Records the daemon this window is attached to; `null` when it disconnects. */
export const attachDaemon = (connection: DaemonConnection | null) => {
  attached.set(connection);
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
  daemon: string | null = attached.get()?.token ?? null,
): Promise<Result> {
  if (!bridge.inside) return client.call<Result>(method, params);
  if (!daemon) throw new Error("This window is not connected to imperium-core.");
  return (await bridge.invoke("runtime_user_call", { method, params, daemon })) as Result;
}

/** A caller that sends each call through the app's own connection (see `callAsUser`). */
export const userCaller = {
  call: <Result,>(method: string, params: unknown = {}): Promise<Result> => {
    const daemon = attached.get()?.token;
    if (!daemon) return Promise.reject(new Error("This window is not connected to imperium-core."));
    return invoke<Result>("runtime_user_call", { method, params, daemon });
  },
};

/**
 * The daemon methods the app makes through `callGated`, because the daemon answers them (some only
 * in one of their forms) to the user's own process alone. `runtime_call.rs` must list each of them
 * in `METHODS`, which a test there checks against this list.
 */
export const GATED_METHODS = [
  "environments.add_folder",
  "environments.remove_folder",
  "environments.delete",
  "environments.agent_delete",
  "plugins.set_enabled",
  "plugins.update",
  "plugins.uninstall",
  "plugins.marketplace_add",
  "plugins.marketplace_remove",
  "models.download",
  "models.test",
  "models.bench",
  "models.unload",
  "initiative.review",
  "session.attach",
  "session.control",
  "session.rewind",
  "session.review_hunk",
  "pull_requests.set_monitor",
] as const;

export type GatedMethod = (typeof GATED_METHODS)[number];

/** The app's refusal, sending nothing, of a window attached to another daemon than the local one. */
const attachedElsewhere = (error: unknown): boolean => /attached to another imperium-core/.test(String(error));

/**
 * `callAsUser` for a `GatedMethod`. A daemon in server mode leaves these open to its token
 * holders, and the app's own connection reaches only the local daemon: when the app says the
 * window is attached to another one, the call goes on the webview's connection, and that daemon
 * decides.
 */
export function callGated<Result>(
  client: Caller,
  method: GatedMethod,
  params: unknown,
  bridge: Bridge = appBridge(),
  daemon: string | null = attached.get()?.token ?? null,
): Promise<Result> {
  return callAsUser<Result>(client, method, params, bridge, daemon).catch((error: unknown) =>
    attachedElsewhere(error) ? client.call<Result>(method, params) : Promise.reject(error),
  );
}

/**
 * `session.attach`. A plain path (not a mention) is copied into the session's store only for the
 * user; mentions and uploaded bytes stay on the webview's connection.
 */
export const attachToSession = <Result,>(
  client: Caller,
  params: { session_id: string | null; name: string; path?: string; data?: string; mention?: boolean },
  bridge: Bridge = appBridge(),
  daemon: string | null = attached.get()?.token ?? null,
): Promise<Result> =>
  params.path !== undefined && !params.mention
    ? callGated<Result>(client, "session.attach", params, bridge, daemon)
    : client.call<Result>("session.attach", params);

/**
 * Whether an environment's own permissions allow more than the user's rules alone (a path grant
 * or an allow rule): starting a session there is the user's own call, made through `userCaller`
 * (imperium-core `rpc/sessions.rs` `widening_permissions`).
 */
export const widensRules = (permissions: PermissionSet | null | undefined): boolean =>
  !!permissions && (permissions.grants.length > 0 || permissions.rules.some((rule) => rule.action === "allow"));

/**
 * The connection a turn in a session is started or steered on (`session.send`, `session.builtin`,
 * `session.agent_resume`, `session.agent_ask`, `session.compare`, `session.merge`, `session.queue`, and resuming or
 * unarchiving it): `own`, the app's (`userCaller`), when the daemon says the session reaches
 * further than a plain one (`SessionSummary.reaches_further`: a persistent or project agent's
 * session, an agent-bound one, or one in an environment whose own permissions allow more), since
 * it answers those only to the user's own process; else the webview's. The daemon's word is used
 * rather than a copy of its rule, which would miss a case such as a project agent's session.
 */
export const turnCallerFor = (
  summary: Pick<SessionSummary, "reaches_further"> | null | undefined,
  own: Caller,
  webview: Caller,
): Caller => (summary?.reaches_further ? own : webview);

/**
 * The app's other own commands (`session_erase`, `plugin_approve`, `auto_merge_enable`,
 * `browser_control`, `browser_act`) through `call`, each naming the daemon this window is attached
 * to (`daemon`, its per-launch token; empty when none): like `runtime_user_call`, the app acts only
 * on the daemon on this computer's local socket and refuses, sending nothing, a session, plugin or
 * pull request named for another.
 */
export const withAttachedDaemon =
  (call: Bridge["invoke"], daemon: () => string | null = () => attached.get()?.token ?? null): Bridge["invoke"] =>
  (command, args) =>
    call(command, { ...args, daemon: daemon() ?? "" });

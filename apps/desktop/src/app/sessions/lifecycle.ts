// A session's beginning and end, and which one is open: create one from the composer, open a
// worktree as one, choose one, delete one, and save one's transcript.

import { invoke, isTauri } from "@tauri-apps/api/core";

import type { SessionCreateParams, SessionCreateResult, SessionSendParams, SessionSubscribeResult, SessionSummary, WorktreeInfo } from "@imperium/protocol";
import { DEFAULT_RESUME_POLICY, newSession } from "@imperium/client";
import { viewTransition } from "@imperium/ui";

import { callAsUser, userCaller, widensRules, withAttachedDaemon } from "../../daemon/userCall";
import { environmentById } from "../../environments/byId";
import { environmentOf } from "../../panels/NavigationPanels";
import type { NewSessionOptions } from "../../panels/NewSessionPanel";
import { eraseSession } from "../../sessions/deleteSession";
import { exportSession } from "../../sessions/exportSession";
import { notConnected, type SessionCtx } from "./context";
import { sendWithBudget } from "./messaging";

/** Whether the model `spec` (a table id or `<endpoint>:<model>`) can reason, from the model rows. */
const modelReasons = (ctx: SessionCtx, spec: string): boolean =>
  (ctx.modelTable?.models ?? []).some((row) => (row.spec === spec || row.id === spec) && row.reasoning) ||
  (ctx.localModels?.models ?? []).some((row) => `${row.runtime}:${row.id}` === spec && row.reasoning);

/** What a session just created is listed as, until the daemon's `session.created` notice brings the rest. */
const createdSummary = (ctx: SessionCtx, created: SessionCreateResult, fallbackFolder: string, readOnly: boolean, wide: boolean): SessionSummary => ({
  session_id: created.session_id,
  project_dir: created.folders[0] ?? fallbackFolder,
  environment_id: created.environment_id,
  folders: created.folders,
  model: created.model,
  isolation: created.isolation,
  title: "",
  status: "idle",
  status_detail: null,
  resume_policy: DEFAULT_RESUME_POLICY,
  background: false,
  hold: null,
  persistent: false,
  archived: false,
  archived_at: null,
  created_at: Date.now(),
  worktrees: created.worktrees,
  pinned: false,
  read_only: readOnly,
  // Until the daemon's summary arrives: what the environment's own permissions say.
  reaches_further: wide,
  // Until the daemon's summary arrives: what the model rows say about the model.
  reasoning: created.model !== null && modelReasons(ctx, created.model),
});

/** Creates a session from the new-session composer and sends its first message; rejects with the daemon's reason. */
export const createSession = (ctx: SessionCtx) => async ({ environmentId, model, worktree, subfolder, readOnly, text }: NewSessionOptions) => {
  const { client } = ctx;
  const env = environmentById(ctx.environments, environmentId);
  if (!client || !env) throw notConnected();
  const params: SessionCreateParams = {
    environment_id: env.id,
    ...(model ? { model } : {}),
    ...(worktree ? { worktree: true } : {}),
    ...(subfolder ? { subfolder } : {}),
    ...(readOnly ? { read_only: true } : {}),
  };
  // A session in an environment whose own permissions allow more is the user's own call: the
  // daemon answers it only on the app's own connection, which does not stay subscribed, so the
  // webview subscribes itself afterwards.
  const wide = widensRules(env.permissions);
  const created = wide
    ? await userCaller.call<SessionCreateResult>("session.create", params)
    : await client.call<SessionCreateResult>("session.create", params);
  if (wide) await client.call<SessionSubscribeResult>("session.subscribe", { session_id: created.session_id });
  ctx.known.current.add(created.session_id);
  const summary = createdSummary(ctx, created, env.folders[0], readOnly, wide);
  ctx.setSessions((all) => ({ ...all, [created.session_id]: newSession(summary, Date.now()) }));
  ctx.setSelected(created.session_id);
  ctx.setEnvId(env.id);
  if (text) {
    // `typed`: the user wrote it, so a leading `/<skill>` is expanded.
    const first: SessionSendParams = { session_id: created.session_id, text, mode: "queue", typed: true };
    void sendWithBudget(ctx, client, first);
  }
};

/** Starts a session on a worktree's folder (the Worktrees panel's Open); `session.created` brings it into the list. */
export const openWorktree = (ctx: SessionCtx) => (row: WorktreeInfo) => {
  const { client } = ctx;
  if (!client) return;
  callAsUser<SessionCreateResult>(client, "session.create", { project_dir: row.path })
    .then((created) => window.setTimeout(() => ctx.setSelected(created.session_id), 1000))
    .catch(ctx.fail("Could not open the worktree"));
};

/** Deletes the session being asked about: only the app's own shell may ask the daemon to (`session_erase`). */
export const eraseAsked = (ctx: SessionCtx) => async () => {
  if (!ctx.deleting) return;
  if (!isTauri()) throw new Error("A session is deleted only from the desktop app.");
  await eraseSession(withAttachedDaemon(invoke), ctx.deleting);
};

/** Saves a session's transcript as Markdown or JSON through the save dialog (a download in a browser). */
export const exportSessionTranscript = (ctx: SessionCtx) => (sessionId: string, format: "markdown" | "json") => {
  const { client } = ctx;
  if (!client) return;
  const confirmWarning = (warning: string) =>
    ctx.confirm({ title: "Save the transcript anyway?", body: warning, confirmLabel: "Save anyway", tone: "danger" });
  exportSession(client, sessionId, format, confirmWarning).catch(ctx.fail("Could not export the transcript"));
};

/**
 * Opens a session; new sessions then start in its environment. `then` runs with the same update
 * (a search hit to scroll to). The session column cross-fades (docs/22, Motion).
 */
export const selectSession = (ctx: SessionCtx) => (sessionId: string, then?: () => void) => {
  viewTransition(() => {
    ctx.setSearchFocus(null);
    ctx.setCompareView(null);
    ctx.setSelected(sessionId);
    // New sessions start in the environment the user is working in.
    const picked = ctx.sessions[sessionId];
    const env = picked ? environmentOf(picked, ctx.environments) : null;
    if (env) ctx.setEnvId(env.id);
    then?.();
  });
};

/** Opens a session at a search hit, which its transcript scrolls to. */
export const openSearchHit = (ctx: SessionCtx) => (sessionId: string, index: number) => {
  selectSession(ctx)(sessionId, () => ctx.setSearchFocus({ sessionId, index, nonce: Date.now() }));
};

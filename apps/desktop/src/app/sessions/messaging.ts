// Sending to the open session: a message, a slash command, the answer to a budget question, and
// changes to messages waiting in its queue.

import type { Attachment, BuiltinCommand, SendMode, SessionSendParams } from "@imperium/protocol";
import { markSent, updateSent, type DaemonClient } from "@imperium/client";

import { budgetStop } from "../../models/budgets";
import { queueParams, type QueueChange } from "../../sessions/queue";
import { builtinParams } from "../../sessions/slash";
import { changeSession, turnCaller, type SessionCtx } from "./context";

/**
 * Sends a message. One that starts a turn gets a status line under it until the agent's
 * first output (waits.ts); when a used-up budget asks first, that line asks instead and
 * [`answerBudget`] sends it again confirmed or drops it. A blocking budget is reported.
 */
export const sendWithBudget = async (ctx: SessionCtx, daemon: DaemonClient, params: SessionSendParams): Promise<boolean> => {
  const id = params.session_id;
  const current = ctx.sessionsRef.current[id];
  // A message for a busy session waits in the queue, which shows it; a new session is idle.
  const starts = params.mode !== "steer" && (!current || !current.busy);
  if (starts) changeSession(ctx, id, (session) => markSent(session, params.text));
  try {
    await turnCaller(ctx, id, daemon).call("session.send", params);
    return true;
  } catch (error) {
    const stop = budgetStop(error);
    if (stop?.action === "ask") {
      changeSession(ctx, id, (session) => updateSent(session.sent ? session : markSent(session, params.text), stop.message));
      // The message waits for the user's answer; it is not lost.
      return true;
    }
    changeSession(ctx, id, (session) => updateSent(session, undefined));
    if (!stop || stop.action === "block") ctx.report(error, "Could not send the message");
    return false;
  }
};

/** Sends a message: it starts a turn, waits in the queue while one runs, or (steer) joins it. */
export const send = (ctx: SessionCtx) => (text: string, mode: SendMode, attachments: Attachment[] = []) => {
  const { client, selected } = ctx;
  if (!client || !selected) return Promise.resolve(false);
  const params: SessionSendParams = {
    session_id: selected,
    text,
    mode,
    typed: true,
    ...(attachments.length > 0 ? { attachments } : {}),
  };
  return sendWithBudget(ctx, client, params);
};

/** A slash command (`/init`, `/code-review`, `/security-review`): the daemon sends its built-in prompt as a user turn. */
export const runBuiltin = (ctx: SessionCtx) => async (command: BuiltinCommand, args: string): Promise<boolean> => {
  const { client, selected } = ctx;
  if (!client || !selected) return false;
  const params = builtinParams(selected, command, args);
  const caller = turnCaller(ctx, selected, client);
  try {
    await caller.call("session.builtin", params);
    return true;
  } catch (error) {
    const stop = budgetStop(error);
    // A used-up budget that asks first: go ahead only when the user confirms.
    if (stop?.action !== "ask") {
      if (!stop || stop.action === "block") ctx.report(error, "Could not run the command");
      return false;
    }
    const confirmed = await ctx.confirm({
      title: "Run past the budget?",
      body: stop.message,
      confirmLabel: "Run anyway",
      cancelLabel: "Don't run",
    });
    if (!confirmed) return false;
    return caller.call("session.builtin", { ...params, confirm_budget: true }).then(
      () => true,
      (retryError: unknown) => {
        ctx.report(retryError, "Could not run the command");
        return false;
      },
    );
  }
};

/** Answers the selected session's budget question: send the waiting message anyway, or drop it. */
export const answerBudget = (ctx: SessionCtx) => (confirm: boolean) => {
  const { client, selected: id } = ctx;
  const sent = id ? ctx.sessions[id]?.sent : null;
  if (!client || !id || !sent) return;
  if (!confirm) {
    changeSession(ctx, id, (session) => updateSent(session, undefined));
    return;
  }
  changeSession(ctx, id, (session) => updateSent(session, null));
  const params: SessionSendParams = { session_id: id, text: sent.text, mode: "queue", confirm_budget: true, typed: true };
  turnCaller(ctx, id, client)
    .call("session.send", params)
    .catch((error: unknown) => {
      changeSession(ctx, id, (session) => updateSent(session, undefined));
      ctx.report(error, "Could not send the message");
    });
};

/**
 * Edits, removes, or steers a queued message. Every window, detached panels included, follows
 * the daemon's `queue_changed`, so the change shows in all of them; a refused change (editing a
 * message that is steering, or one already delivered) is reported.
 */
export const changeQueued = (ctx: SessionCtx) => (id: string, change: QueueChange) => {
  const { client, selected } = ctx;
  if (!client || !selected) return;
  turnCaller(ctx, selected, client).call("session.queue", queueParams(selected, id, change)).catch(ctx.fail("Could not change the queued message"));
};

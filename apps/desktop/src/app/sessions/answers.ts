// The user's answers to what an agent asks: a permission request, a question, an approval. Each
// is the user's own call, so it goes on the app's own connection (`userCaller`).

import type { PermissionDecision, PermissionRule } from "@imperium/protocol";
import { markAnswered, markQuestionsAnswered } from "@imperium/client";

import { userCaller } from "../../daemon/userCall";
import { modJustSwitched } from "../../mods/switchGuard";
import type { SessionCtx } from "./context";

/** Answers a permission request of the open session. */
export const respond = (ctx: SessionCtx) => (requestId: number, decision: PermissionDecision) => {
  const { client, selected } = ctx;
  if (!client || !selected) return;
  // Denying grants nothing, so it is never held back.
  if (decision !== "deny" && modJustSwitched()) return;
  const answered = () => ctx.setSessions((all) => ({ ...all, [selected]: markAnswered(all[selected], requestId, decision) }));
  // An answer that also saves rules or switches the mode can be refused, and the request then still
  // waits: it is marked only once the daemon took it.
  const lasting = typeof decision === "object" ? "allow_always" in decision : decision === "allow_and_switch_mode";
  if (!lasting) answered();
  userCaller
    .call("session.respond", { session_id: selected, request_id: requestId, decision })
    .then(() => {
      if (lasting) answered();
    })
    .catch(ctx.fail("Could not send your answer"));
};

/**
 * "Always allow" on a daemon that predates `allow_always`: saves the suggested rule (in the session's
 * environment), then allows the request.
 */
export const alwaysAllow = (ctx: SessionCtx) => (requestId: number, rule: PermissionRule) => {
  const { client, selected } = ctx;
  if (!client || !selected || modJustSwitched()) return;
  const sessionId = selected;
  userCaller
    .call("permissions.add_rule", { session_id: sessionId, rule })
    .then(() => {
      ctx.setSessions((all) => ({ ...all, [sessionId]: markAnswered(all[sessionId], requestId, "allow") }));
      return userCaller.call("session.respond", { session_id: sessionId, request_id: requestId, decision: "allow" });
    })
    .catch(ctx.fail("Could not save the permission rule"));
};

/** Answers the questions an agent of the open session asked. */
export const answer = (ctx: SessionCtx) => (requestId: number, answers: string[]) => {
  const { client, selected } = ctx;
  if (!client || !selected || modJustSwitched()) return;
  ctx.setSessions((all) => ({ ...all, [selected]: markQuestionsAnswered(all[selected], requestId) }));
  userCaller.call("session.answer", { session_id: selected, request_id: requestId, answers }).catch(ctx.fail("Could not send your answers"));
};

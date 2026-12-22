import { applyEvent, newSession, type DaemonClient, type SessionState } from "@imperium/client";
import type { AgentEvent, SessionEventParams, SessionSubscribeResult, SessionSummary } from "@imperium/protocol";

/**
 * Follows a session read-only: its history first, then each event as it comes. Events that arrive
 * before the history are held and applied after it. Returns a function that stops following.
 */
export function followSession(
  client: Pick<DaemonClient, "call" | "onNotification">,
  summary: SessionSummary,
  onChange: (session: SessionState) => void,
  onFailure: (reason: unknown) => void,
): () => void {
  let session: SessionState | null = null;
  let live = true;
  const early: AgentEvent[] = [];
  const stop = client.onNotification(({ method, params }) => {
    if (method !== "session.event") return;
    const { session_id, agent_id, event } = params as SessionEventParams;
    if (session_id !== summary.session_id) return;
    if (session === null) {
      early.push({ agent_id, event });
      return;
    }
    session = applyEvent(session, { agent_id, event });
    onChange(session);
  });
  client.call<SessionSubscribeResult>("session.subscribe", { session_id: summary.session_id }).then(
    ({ history }) => {
      if (!live) return;
      session = [...history, ...early].reduce((state, event) => applyEvent(state, event), newSession(summary));
      onChange(session);
    },
    (reason: unknown) => {
      if (live) onFailure(reason);
    },
  );
  return () => {
    live = false;
    stop();
  };
}

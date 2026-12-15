// What the app shows of itself to mods, and how it answers a mod's `sessions.select` request
// (the `sessions:select` permission). Pure, so it runs under node's test runner.

import type { DaemonClient } from "@imperium/client";
import type { SessionSnapshot } from "@imperium/mod-sdk";

/** What the app shows of itself to mods; the frame reads it through requests and pushes. */
export type ModHost = {
  sessions: SessionSnapshot[];
  selected: string | null;
  client: DaemonClient | null;
  /** Shows a session in the app's main session panel (a panel window asks the main window). */
  select: (sessionId: string) => void;
};

/**
 * Answers a `sessions.select` request: shows the session when it is listed and says whether it
 * did. A missing, mistyped or unknown id changes nothing and answers false (never an error).
 */
export function selectSession(host: Pick<ModHost, "sessions" | "select">, params: Record<string, unknown>): boolean {
  const id = params.sessionId;
  if (typeof id !== "string" || !host.sessions.some((s) => s.sessionId === id)) return false;
  host.select(id);
  return true;
}

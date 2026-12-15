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
export function selectSession(
  host: Pick<ModHost, "sessions" | "select">,
  params: Record<string, unknown>,
  modId: string,
  now: number = Date.now(),
): boolean {
  const id = params.sessionId;
  if (typeof id !== "string" || !host.sessions.some((s) => s.sessionId === id)) return false;
  // One switch per mod per interval: a mod cannot hold the window hostage by calling in a loop.
  const last = lastSelect.get(modId);
  if (last !== undefined && now - last < SELECT_INTERVAL_MS) return false;
  lastSelect.set(modId, now);
  host.select(id);
  return true;
}

/** The shortest time (ms) between two `sessions.select` switches by one mod. */
export const SELECT_INTERVAL_MS = 500;
const lastSelect = new Map<string, number>();

/** Forgets the throttle (tests). */
export const resetSelectThrottle = (): void => lastSelect.clear();

/** Whether the main window acts on a panel window's select event: only for a session it lists (then it also comes forward). */
export const acceptsSelect = (known: Record<string, unknown>, sessionId: unknown): sessionId is string =>
  typeof sessionId === "string" && Object.hasOwn(known, sessionId);

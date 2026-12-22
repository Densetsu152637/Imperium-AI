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

/** How long (ms) a gesture inside a mod stands for the switch it asks for. */
export const GESTURE_MS = 1000;
const gestures = new Map<string, number>();

/** Notes a user's gesture inside mod `modId`; it is good for one switch. */
export const recordGesture = (modId: string, now: number = Date.now()): void => void gestures.set(modId, now);

/** Whether the browser counts the user as acting right now (false where it cannot say). */
export const userIsActing = (): boolean => globalThis.navigator?.userActivation?.isActive === true;

/**
 * Whether `event` is a user's own press: a primary pointer release, or Enter or Space going down.
 * Self-contained: a mod frame runs its source text (requestBridge.ts).
 */
export const isUserGesture = (event: { isTrusted: boolean; type: string; button?: number; key?: string; repeat?: boolean }): boolean =>
  event.isTrusted &&
  ((event.type === "pointerup" && event.button === 0) || (event.type === "keydown" && !event.repeat && (event.key === "Enter" || event.key === " ")));

/**
 * Answers a `sessions.select` request: shows the session when it is listed and the user just made
 * a gesture inside the mod, and says whether it did. Anything else changes nothing and answers
 * false (never an error). `acting` is the caller's check that the user is at this mod now.
 */
export function selectSession(
  host: Pick<ModHost, "sessions" | "select">,
  params: Record<string, unknown>,
  modId: string,
  acting: boolean,
  now: number = Date.now(),
): boolean {
  const id = params.sessionId;
  if (typeof id !== "string" || !host.sessions.some((s) => s.sessionId === id)) return false;
  const gesture = gestures.get(modId);
  if (!acting || gesture === undefined || now - gesture > GESTURE_MS) return false;
  // One switch per mod per interval: a mod cannot hold the window hostage by calling in a loop.
  const last = lastSelect.get(modId);
  if (last !== undefined && now - last < SELECT_INTERVAL_MS) return false;
  lastSelect.set(modId, now);
  gestures.delete(modId);
  host.select(id);
  return true;
}

/** The shortest time (ms) between two `sessions.select` switches by one mod. */
export const SELECT_INTERVAL_MS = 500;
const lastSelect = new Map<string, number>();

/** Forgets the throttle and the gestures (tests). */
export const resetSelectThrottle = (): void => {
  lastSelect.clear();
  gestures.clear();
};

/** Whether the main window acts on a panel window's select event: only for a session it lists (then it also comes forward). */
export const acceptsSelect = (known: Record<string, unknown>, sessionId: unknown): sessionId is string =>
  typeof sessionId === "string" && Object.hasOwn(known, sessionId);

// Opening a pet's session: a double-click (or Enter) on a pet shows its linked session in the
// app's session panel. Pure helpers plus one small effect, so the rules are testable without a DOM.

import type { Nursery } from "./nursery.ts";

/** A double-click that ends this soon (ms) after a pet was dropped is the end of a drag, not an open. */
export const OPEN_AFTER_DROP_MS = 400;

/** Whether a double-click at `now` may open: not within `OPEN_AFTER_DROP_MS` of a drag's drop (`droppedAt`, 0 when none). */
export const mayOpen = (droppedAt: number, now: number): boolean => droppedAt === 0 || now - droppedAt >= OPEN_AFTER_DROP_MS;

/** Whether a key press opens the pet: plain Enter or shift-Enter, not a held key repeating (arrow keys move the pet; space pats it). */
export const opensOnKey = (e: { key: string; altKey: boolean; ctrlKey: boolean; metaKey: boolean; repeat?: boolean }): boolean =>
  e.key === "Enter" && !e.repeat && !e.altKey && !e.ctrlKey && !e.metaKey;

/** The slice of the mod context opening needs. */
export type Selector = { sessions: { select(sessionId: string): Promise<boolean> } };

/**
 * Shows pet `key`'s session in the app. A pet with no session (an extra pet, or one whose session
 * is gone), a refused request and a missing permission are all a quiet no-op. Resolves whether the
 * app switched.
 */
export async function openSession(ctx: Selector, nursery: Pick<Nursery, "sessionOf">, key: string): Promise<boolean> {
  const id = nursery.sessionOf(key);
  if (id === null) return false;
  try {
    return await ctx.sessions.select(id);
  } catch {
    return false;
  }
}

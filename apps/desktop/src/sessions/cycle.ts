// Switching sessions by key: the session a step away from the open one, in list order. Pure so
// node's test runner can import it.

import type { SessionSummary } from "@imperium/protocol";

import { nestBranches } from "./branches.ts";

/**
 * The open sessions' ids in the order the Sessions panel draws them: group by group, each branch
 * right after the session it was branched from (`nestBranches`, as the panel does per group).
 */
export function listedIds(groups: readonly { sessions: readonly { summary: SessionSummary }[] }[]): string[] {
  return groups.flatMap((group) => nestBranches(group.sessions).map((nested) => nested.session.summary.session_id));
}

/**
 * The id of the session `delta` steps from `selected` among `ids` (the open sessions in list
 * order), wrapping at both ends. With no session open, +1 gives the first and -1 the last. Null
 * when there is nothing to switch to: no sessions, or only the open one.
 */
export function adjacentSession(ids: readonly string[], selected: string | null, delta: 1 | -1): string | null {
  if (ids.length === 0) return null;
  const at = selected === null ? -1 : ids.indexOf(selected);
  if (at === -1) return delta === 1 ? ids[0]! : ids[ids.length - 1]!;
  if (ids.length === 1) return null;
  return ids[(at + delta + ids.length) % ids.length]!;
}

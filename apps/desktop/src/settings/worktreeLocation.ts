// Settings → Worktrees' notice about the deprecated `sessions.worktree_dir` (from
// `worktrees.location`): when to show it, what it says, and whether its move can run.

import type { WorktreesLocationResult } from "@imperium/protocol";

/** Where a layer is, in words, for a key that comes from somewhere the app does not rewrite. */
const LAYER: Record<string, string> = {
  user: "your config.toml",
  app: "the app's model settings file",
  project: "a project's file",
  env: "an environment variable (IMPERIUM_SESSIONS__WORKTREE_DIR)",
};

export type LegacyNotice = {
  /** What the notice says. */
  text: string;
  /** Whether "Move to Worktrees settings" can run. */
  canMove: boolean;
  /** Why it cannot, shown beside the disabled button. */
  reason: string | null;
};

/** The notice for `result`, or null when the deprecated key is not set. */
export function legacyNotice(result: WorktreesLocationResult | null): LegacyNotice | null {
  const legacy = result?.legacy;
  if (!legacy) return null;
  const from = LAYER[legacy.source] ?? legacy.source;
  const text = legacy.in_effect
    ? `Worktrees go to ${legacy.dir} because of the older setting sessions.worktree_dir in ${from}. ` +
      `Moving it sets Location to custom with ${legacy.custom_path ?? legacy.dir} here, so worktrees keep going to the same folder.`
    : `The older setting sessions.worktree_dir (${legacy.dir}, in ${from}) has no effect: the Location below wins. Moving it removes it.`;
  if (legacy.refused) return { text, canMove: false, reason: legacy.refused };
  if (legacy.source !== "user") {
    return { text, canMove: false, reason: `It is set in ${from}, which Imperium does not rewrite; change it there.` };
  }
  return { text, canMove: true, reason: null };
}

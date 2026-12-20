// Which session folders the one-time move to environments (migrateProjects.ts) adopts: only a
// session from before environments, one the daemon files under no environment, working in its
// own folder. A session in an environment already has one, and a session on a git worktree works
// in a folder Imperium made for it (`<data>/worktrees/...`), which must never become an
// environment: a fresh window (a new browser profile, cleared storage) would otherwise make one
// for every worktree it found, and warn about each worktree since removed (F-04).

import type { SessionSummary } from "@imperium/protocol";

/** The folders of the sessions that predate environments, in order. */
export const foldersFromBefore = (summaries: Pick<SessionSummary, "project_dir" | "environment_id" | "worktrees">[]): string[] =>
  summaries.filter((summary) => !summary.environment_id && (summary.worktrees ?? []).length === 0).map((summary) => summary.project_dir);

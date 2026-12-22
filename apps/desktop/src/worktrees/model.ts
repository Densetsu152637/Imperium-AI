// The Worktrees pane's logic (docs/07 and docs/14, `worktrees.list`): how the rows are grouped by
// repository, which actions each row offers and why one is off, and how sizes and distances are
// worded. Pure, so it is tested without a window (test/worktrees.test.ts).

import type { WorktreeInfo } from "@imperium/protocol";

/** A repository's worktrees, the main checkout first. */
export type RepoGroup = { repo: string; rows: WorktreeInfo[] };

/** What one row's buttons do: whether each is offered, and for the ones that are not, why. */
export type RowActions = {
  open: boolean;
  /** Bring the base line's new commits in. */
  sync: { enabled: boolean; reason?: string };
  /** Merge the branch into its owner's files. */
  merge: { enabled: boolean; reason?: string };
  /** Remove the worktree; `risky` rows ask for confirmation and offer "Remove anyway". */
  remove: { enabled: boolean; reason?: string; risky: boolean };
};

const KIB = 1024;
const UNITS = ["B", "KiB", "MiB", "GiB", "TiB"];

/** A size as people read it; a walk that stopped at its limit is a lower bound, marked "at least". */
export function formatBytes(bytes: number, capped = false): string {
  let value = bytes;
  let unit = 0;
  while (value >= KIB && unit < UNITS.length - 1) {
    value /= KIB;
    unit += 1;
  }
  const shown = unit === 0 ? `${Math.round(value)} ${UNITS[unit]}` : `${value.toFixed(value >= 100 ? 0 : 1)} ${UNITS[unit]}`;
  return capped ? `at least ${shown}` : shown;
}

/** How far a worktree is from its base line: "2 ahead, 1 behind", or "level". */
export function distance(row: Pick<WorktreeInfo, "ahead" | "behind" | "main">): string {
  if (row.main) return "main checkout";
  const parts = [row.ahead > 0 ? `${row.ahead} ahead` : "", row.behind > 0 ? `${row.behind} behind` : ""].filter(Boolean);
  return parts.length > 0 ? parts.join(", ") : "level";
}

/** Who made the worktree, in a line. */
export function ownerLabel(row: Pick<WorktreeInfo, "owner" | "main">): string {
  if (row.main) return "Main checkout";
  const { kind, session_id: session, task_id: task } = row.owner;
  const short = session ? session.slice(0, 8) : "";
  if (kind === "session") return short ? `Session ${short}` : "Session";
  if (kind === "writer") return task ? `Writer ${task}${short ? ` (session ${short})` : ""}` : "Writer";
  return "Not made by Imperium";
}

/** The folder's own name, for a row's title. */
export function folderName(path: string): string {
  const parts = path.split(/[/\\]+/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/** The last two parts of a path, so repositories with the same folder name can be told apart. */
export function shortRepo(repo: string): string {
  const parts = repo.split(/[\/]+/).filter(Boolean);
  return parts.slice(-2).join("/") || repo;
}

/**
 * The worktrees grouped by repository, in the order the daemon gave them (by repository, the main
 * checkout first). With `environmentId`, only the rows of that environment's repositories: the
 * ones an environment worked in, or whose main checkout holds one of its folders.
 */
export function groupByRepo(rows: WorktreeInfo[], environmentId: string | null = null): RepoGroup[] {
  const groups: RepoGroup[] = [];
  const shown = environmentId ? rows.filter((row) => row.environment_id === environmentId) : rows;
  for (const row of shown) {
    const group = groups.find((known) => known.repo === row.repo);
    if (group) group.rows.push(row);
    else groups.push({ repo: row.repo, rows: [row] });
  }
  return groups;
}

/** Whether removing the row would lose work: uncommitted changes or commits its base line lacks. */
export function holdsWork(row: Pick<WorktreeInfo, "dirty" | "ahead">): boolean {
  return row.dirty || row.ahead > 0;
}

/** Which of a row's buttons are offered. */
export function actionsFor(row: WorktreeInfo): RowActions {
  const own = row.owner.kind !== "external";
  const sync =
    row.main
      ? { enabled: false, reason: "The main checkout is the base line." }
      : !own
        ? { enabled: false, reason: "Imperium did not make this worktree; use git in it." }
        : row.owner.kind === "writer"
          ? { enabled: false, reason: "A writer's worktree is merged into its session, not synced." }
          : row.behind === 0
            ? { enabled: false, reason: "Nothing new on the base line." }
            : { enabled: true };
  const merge =
    row.main
      ? { enabled: false, reason: "Merge branches into the main checkout with git." }
      : !own
        ? { enabled: false, reason: "Imperium did not make this worktree; merge its branch with git." }
        : !holdsWork(row)
          ? { enabled: false, reason: "Nothing to merge." }
          : { enabled: true };
  const remove = row.main
    ? { enabled: false, reason: "The main checkout is never removed.", risky: false }
    : { enabled: true, risky: holdsWork(row) };
  return { open: true, sync, merge, remove };
}

/**
 * Why a row's actions cannot run, one line per action that is off, each led by the action's name.
 * The row shows these as text, so a reason is never only in a tooltip.
 */
export function blockedLines(actions: RowActions): string[] {
  const named = [
    ["Sync", actions.sync],
    ["Merge", actions.merge],
    ["Remove", actions.remove],
  ] as const;
  return named.flatMap(([name, action]) => (action.enabled ? [] : [`${name}: ${action.reason ?? "Not available."}`]));
}

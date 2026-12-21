// Merging a branch back into its source (`session.merge`, docs/14): how the dry run's outcome is
// worded in the merge dialog and when the Merge button is offered. Pure, so they are tested
// without a window (test/merge.test.ts).

import type { SessionMergeResult } from "@imperium/protocol";

/** What the dialog shows about a dry run (or a finished merge). */
export type MergeOutcome = {
  /** `ok` when the merge can be made (or was), `warn` when something is in its way or there is nothing to do. */
  tone: "ok" | "warn" | "info";
  /** One line: what the merge does or why it cannot. */
  headline: string;
  /** Per repository, the lines to list under the headline. */
  repos: { repo: string; lines: string[] }[];
};

const files = (count: number): string => `${count} file${count === 1 ? "" : "s"}`;

/** Whether the dry run found files to merge with nothing in the way, so Merge is offered. */
export function canMerge(result: SessionMergeResult | null): boolean {
  if (!result || result.merged || result.nothing_to_merge) return false;
  const changed = result.repos.reduce((sum, repo) => sum + repo.changed.length, 0);
  return (
    changed > 0 &&
    result.repos.every((repo) => repo.conflicts.length === 0 && repo.skipped_secrets.length === 0 && !repo.error)
  );
}

/** The dialog's wording for a dry run, or for the merge that followed it. */
export function mergeOutcome(result: SessionMergeResult): MergeOutcome {
  const repos = result.repos.map((repo) => ({
    repo: repo.repo,
    lines: [
      ...(repo.error ? [`Could not be merged: ${repo.error}`] : []),
      ...repo.conflicts.map((path) => `Conflict: ${path}`),
      ...repo.skipped_secrets.map((path) => `Secret file, never merged: ${path}`),
      ...repo.skipped_submodules.map((path) => `Submodule, not moved: ${path}`),
      ...repo.changed.map((path) => `Changed: ${path}`),
    ],
  }));
  const changed = result.repos.reduce((sum, repo) => sum + repo.changed.length, 0);
  const conflicts = result.repos.reduce((sum, repo) => sum + repo.conflicts.length, 0);
  const secrets = result.repos.reduce((sum, repo) => sum + repo.skipped_secrets.length, 0);
  const failed = result.repos.some((repo) => repo.error);
  if (result.merged) {
    const undo = result.checkpoint !== undefined ? ` Rewind the files to checkpoint ${result.checkpoint} to undo it.` : "";
    return {
      tone: "ok",
      headline: `Merged ${files(changed)} into the source.${undo}${result.archived ? " The branch was archived." : ""}`,
      repos,
    };
  }
  if (result.nothing_to_merge) return { tone: "info", headline: `Nothing to merge: ${result.nothing_to_merge}`, repos };
  if (conflicts > 0) {
    return {
      tone: "warn",
      headline: `Not merged: ${files(conflicts)} changed differently in both. Nothing was written; resolve them first.`,
      repos,
    };
  }
  if (secrets > 0) {
    return {
      tone: "warn",
      headline: `Not merged: ${files(secrets)} that hold secrets would change. Nothing was written.`,
      repos,
    };
  }
  if (failed) return { tone: "warn", headline: "Not merged: a repository could not be merged. Nothing was written.", repos };
  return { tone: "ok", headline: `Merging changes ${files(changed)} in the source. Its own edits stay.`, repos };
}

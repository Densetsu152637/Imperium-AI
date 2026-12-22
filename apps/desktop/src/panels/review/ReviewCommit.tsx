// The review pane's commit box: the repository, the message, and Commit or Open pull request, or
// the question the permission rules ask first.

import { GitCommitHorizontal, GitPullRequest } from "lucide-react";
import { useId } from "react";

import { Select } from "../../components/Select";
import { repoName, reviewBlocked } from "../../review/review";
import type { Pending } from "./reviewHooks";

/** What the commit box shows and does. */
interface ReviewCommitProps {
  repos: string[];
  chosenRepo: string | null;
  onRepo: (root: string) => void;
  commitMessage: string;
  /** The user typed the message (it is no longer replaced by the suggestion). */
  onMessage: (text: string) => void;
  pending: Pending | null;
  onCancelPending: () => void;
  working: boolean;
  busy: boolean;
  onCommit: (confirmed: boolean) => void;
  onOpenPullRequest: (confirmed: boolean) => void;
}

/** The commit box, shown while the chosen repository has changed files. */
export function ReviewCommit({
  repos,
  chosenRepo,
  onRepo,
  commitMessage,
  onMessage,
  pending,
  onCancelPending,
  working,
  busy,
  onCommit,
  onOpenPullRequest,
}: ReviewCommitProps) {
  const reasonId = useId();
  // Why Commit and Open pull request cannot run now, in words under them.
  const blocked = reviewBlocked(busy, working) ?? (commitMessage.trim() ? null : "Enter a commit message first.");
  return (
    <div className="review-commit">
      {repos.length > 1 && (
        <Select
          value={chosenRepo ?? ""}
          options={repos.map((root) => ({ value: root, label: repoName(root) }))}
          onChange={onRepo}
          aria-label="Repository to commit in"
        />
      )}
      <textarea
        className="field"
        value={commitMessage}
        onChange={(event) => onMessage(event.target.value)}
        rows={3}
        aria-label="Commit message"
        placeholder="Commit message"
      />
      {pending ? (
        <div className="review-confirm" role="alertdialog" aria-label="Confirm">
          <span>
            {pending.kind === "commit"
              ? `Commit ${pending.files.length} file${pending.files.length === 1 ? "" : "s"} to ${repoName(chosenRepo ?? "")}?`
              : "Push the branch and open a pull request?"}
          </span>
          <button className="primary small" disabled={working} onClick={() => void (pending.kind === "commit" ? onCommit(true) : onOpenPullRequest(true))}>
            {working ? "Working…" : pending.kind === "commit" ? "Commit" : "Open"}
          </button>
          <button className="ghost small" onClick={onCancelPending}>
            Cancel
          </button>
        </div>
      ) : (
        <>
          <div className="review-actions">
            <button className="primary small" disabled={blocked !== null} aria-describedby={blocked ? reasonId : undefined} onClick={() => void onCommit(false)}>
              <GitCommitHorizontal aria-hidden="true" /> Commit
            </button>
            <button className="ghost small" disabled={blocked !== null} aria-describedby={blocked ? reasonId : undefined} onClick={() => void onOpenPullRequest(false)}>
              <GitPullRequest aria-hidden="true" /> Open pull request
            </button>
          </div>
          {/* Always drawn, empty when nothing is blocked: its height is kept, so nothing under it moves. */}
          <p className="muted review-reason" id={reasonId}>
            {blocked}
          </p>
        </>
      )}
    </div>
  );
}

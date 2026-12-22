// The review pane: the files the open session changed since one of its
// checkpoints (the session's start by default), each as a unified diff whose hunks are accepted
// (kept, and no longer shown) or rejected (reverted in the working tree). Under the files, a
// commit message prefilled from the session's title, *Commit*, and *Open pull request*; both ask
// before running unless a permission rule allows them. The checkpoint picker's menu also rewinds
// the session to a checkpoint (files, conversation, or both).

import { History, RefreshCw } from "lucide-react";
import { useId, useState } from "react";
import type { SessionReviewResult } from "@imperium/protocol";

import { EmptyState, Notice } from "@imperium/ui";
import { IconButton } from "../components/IconButton";
import { LoadingState } from "../components/LoadingState";
import { Menu, type MenuItem } from "../components/Menu";
import { Select } from "../components/Select";
import type { DaemonClient, SessionState } from "@imperium/client";
import { checkpointLabel, filesIn, reviewBlocked } from "../review/review";
import { ReviewCommit } from "./review/ReviewCommit";
import { ReviewFileView } from "./review/ReviewFiles";
import { useHunkAction, useReviewState, useRewind, useRewindItems, useRun, useShipActions } from "./review/reviewHooks";

/** The bar: the checkpoint the review is since, Refresh, and the rewind menu. */
function ReviewBar({
  review,
  checkpoints,
  firstTurn,
  rewindItems,
  busy,
  onSince,
  onRefresh,
}: {
  review: SessionReviewResult | null;
  checkpoints: SessionReviewResult["checkpoints"];
  firstTurn: number | null;
  rewindItems: MenuItem[];
  busy: boolean;
  onSince: (since: number | null) => void;
  onRefresh: () => void;
}) {
  const sinceId = useId();
  return (
    <div className="review-bar">
      <div className="review-since">
        {checkpoints.length === 0 ? (
          // Nothing to choose from yet: the words, not a select that cannot open.
          <span>Since the session's start</span>
        ) : (
          <>
            <label htmlFor={sinceId}>Since</label>
            <Select
              id={sinceId}
              value={review?.since != null ? String(review.since) : ""}
              options={checkpoints.map((checkpoint) => ({
                value: String(checkpoint.number),
                label: checkpointLabel(checkpoint, checkpoint.number === firstTurn),
              }))}
              onChange={(value) => onSince(value ? Number(value) : null)}
              placeholder="the session's start"
              aria-label="Review changes since this checkpoint"
            />
          </>
        )}
      </div>
      <span className="review-bar-tools">
        <IconButton icon={RefreshCw} label="Refresh the review" tooltip="Refresh" onClick={onRefresh} />
        {rewindItems.length > 0 && !busy && <Menu label="Rewind to a checkpoint" icon={History} items={rewindItems} />}
      </span>
    </div>
  );
}

/** Why the session cannot be reviewed. */
function NoReview({ reason }: { reason: string | null | undefined }) {
  return (
    <EmptyState
      className="compact"
      title="No review"
      body={reason ? `${reason.replace(/\.$/, "")}.` : "This session has no checkpoints."}
    />
  );
}

/** The review pane of the open session. */
export function ReviewPanel({
  session,
  client,
  onOpenSession,
}: {
  session: SessionState | null;
  client: DaemonClient | null;
  /** Opens a session (the fork a conversation rewind makes). */
  onOpenSession?: (sessionId: string) => void;
}) {
  const sessionId = session?.summary.session_id ?? null;
  const busy = session?.busy ?? false;
  const [repo, setRepo] = useState<string | null>(null);
  const state = useReviewState(client, sessionId, busy);
  const { review, error, notice, command, pending, commitMessage, load } = state;
  const { working, run } = useRun(state.setError);
  const actOnHunk = useHunkAction(client, sessionId, state, run);

  const repos = review?.repos ?? [];
  const chosenRepo = repo && repos.includes(repo) ? repo : (repos[0] ?? null);
  const files = review?.files ?? [];
  const repoFiles = chosenRepo ? filesIn(files, chosenRepo) : [];
  const { commit, openPullRequest } = useShipActions(client, sessionId, chosenRepo, state, run);
  const rewind = useRewind(client, sessionId, state, run, onOpenSession);
  const { items: rewindItems, checkpoints, firstTurn } = useRewindItems(state, rewind, sessionId, client);

  // Why Accept, Reject, Commit and Open pull request cannot run now, in words (reviewBlocked).
  const blocked = reviewBlocked(busy, working);

  if (!session || !client) {
    return <EmptyState className="compact" title="No session open" body="Open a session to review what it changed." />;
  }
  if (review && !review.available) return <NoReview reason={review.reason} />;

  return (
    <div className="review">
      <ReviewBar
        review={review}
        checkpoints={checkpoints}
        firstTurn={firstTurn}
        rewindItems={rewindItems}
        busy={busy}
        onSince={state.setSince}
        onRefresh={() => void load()}
      />
      {error && <Notice tone="danger">{error}</Notice>}
      {notice && <Notice tone={notice.tone}>{notice.text}</Notice>}
      {!review && !error && !busy && <LoadingState inline label="Loading changes…" />}
      {review && files.length === 0 && (
        <EmptyState
          className="compact"
          title="No changes to review"
          body={
            checkpoints.length === 0
              ? "A checkpoint is recorded before each turn that changes files."
              : "No changes left to review since this checkpoint."
          }
        />
      )}
      {/* Always drawn while there are files, empty when nothing is blocked: its height is kept, so the rows
          do not move under the pointer each time an Accept or Reject starts and ends. */}
      {files.length > 0 && (
        <p className="muted review-reason" role="status">
          {blocked}
        </p>
      )}
      <ul className="review-files" aria-label="Changed files">
        {files.map((file) => (
          <ReviewFileView
            key={`${file.repo}\u0000${file.path}`}
            file={file}
            showRepo={repos.length > 1}
            disabled={working || busy}
            onAct={(hunk, action) => void actOnHunk(file, hunk, action)}
          />
        ))}
      </ul>
      {repoFiles.length > 0 && (
        <ReviewCommit
          repos={repos}
          chosenRepo={chosenRepo}
          onRepo={setRepo}
          commitMessage={commitMessage}
          onMessage={(text) => {
            state.setCommitMessage(text);
            state.setEdited(true);
          }}
          pending={pending}
          onCancelPending={() => state.setPending(null)}
          working={working}
          busy={busy}
          onCommit={(confirmed) => void commit(confirmed)}
          onOpenPullRequest={(confirmed) => void openPullRequest(confirmed)}
        />
      )}
      {command && (
        <pre className="review-command" aria-label="Commands to open the pull request">
          {command}
        </pre>
      )}
    </div>
  );
}

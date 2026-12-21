// The review pane's changed files: each file with its status, counts and hunks, and the accept and
// reject tools of a file or a hunk.

import { Check, Undo2 } from "lucide-react";
import type { ReviewFile, ReviewHunk } from "@imperium/protocol";

import { EmptyState } from "@imperium/ui";
import { IconButton } from "../../components/IconButton";
import { lineCounts, lineKind, repoName } from "../../review/review";

/** What a tool does to a file or a hunk. */
export type HunkAction = "accept" | "reject";

/** One changed file as a folded diff: status letter, path, line counts and its hunks. */
export function ReviewFileView({
  file,
  showRepo,
  disabled,
  onAct,
}: {
  file: ReviewFile;
  showRepo: boolean;
  disabled: boolean;
  onAct: (hunk: string, action: HunkAction) => void;
}) {
  const counts = lineCounts(file);
  return (
    <li className="review-file">
      <details open>
        <summary>
          <span className={`review-status review-${file.status}`} title={file.status}>
            {file.status === "added" ? "A" : file.status === "deleted" ? "D" : "M"}
          </span>
          <span className="review-path" title={file.path}>
            {showRepo && <span className="review-repo">{repoName(file.repo)}/</span>}
            {file.path}
          </span>
          {!file.binary && (
            <span className="review-counts">
              <span className="review-add">+{counts.added}</span> <span className="review-del">−{counts.removed}</span>
            </span>
          )}
          <HunkTools disabled={disabled} what="this file" onAct={(action) => onAct(`file:${file.id}`, action)} />
        </summary>
        {file.binary ? (
          <EmptyState className="compact" title="Binary or large file" body="Accept or reject it whole." />
        ) : (
          file.hunks.map((hunk) => (
            <HunkView key={hunk.id} hunk={hunk} disabled={disabled} onAct={(action) => onAct(hunk.id, action)} />
          ))
        )}
      </details>
    </li>
  );
}

function HunkView({ hunk, disabled, onAct }: { hunk: ReviewHunk; disabled: boolean; onAct: (action: HunkAction) => void }) {
  return (
    <div className="review-hunk">
      <div className="review-hunk-header">
        <code title={hunk.header}>{hunk.header}</code>
        <HunkTools disabled={disabled} what="this change" onAct={onAct} />
      </div>
      <pre className="review-lines">
        {hunk.lines.map((line, index) => (
          <span key={index} className={`review-line review-line-${lineKind(line)}`}>
            {line}
            {"\n"}
          </span>
        ))}
      </pre>
    </div>
  );
}

function HunkTools({ disabled, what, onAct }: { disabled: boolean; what: string; onAct: (action: HunkAction) => void }) {
  return (
    <span className="review-tools">
      <IconButton
        icon={Check}
        size="sm"
        className="row-tool"
        disabled={disabled}
        onClick={(event) => {
          event.preventDefault();
          onAct("accept");
        }}
        label={`Accept ${what}`}
        tooltip={`Accept ${what}: keep it and stop showing it`}
      />
      <IconButton
        icon={Undo2}
        size="sm"
        variant="danger"
        className="row-tool"
        disabled={disabled}
        onClick={(event) => {
          event.preventDefault();
          onAct("reject");
        }}
        label={`Reject ${what}`}
        tooltip={`Reject ${what}: revert it in the working tree`}
      />
    </span>
  );
}

// The review pane's changed files: each file with its status, counts and hunks, and the accept and
// reject tools of a file or a hunk. A file's row folds its hunks with a button of its own; the
// Accept and Reject tools sit beside that button, not inside it (a control inside a control is
// one a screen reader cannot reach).

import { Check, ChevronDown, ChevronRight, Undo2 } from "lucide-react";
import { useId, useState } from "react";
import type { ReviewFile, ReviewHunk } from "@imperium/protocol";

import { EmptyState } from "@imperium/ui";
import { IconButton } from "../../components/IconButton";
import { Tooltip } from "../../components/Tooltip";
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
  const [open, setOpen] = useState(true);
  const bodyId = useId();
  return (
    <li className="review-file">
      <div className="review-file-head">
        {/* The path can be cut short: the tooltip gives it whole, on hover and keyboard focus. */}
        <Tooltip text={showRepo ? `${repoName(file.repo)}/${file.path}` : file.path} describe={false}>
          <button type="button" className="review-fold" aria-expanded={open} aria-controls={bodyId} onClick={() => setOpen((value) => !value)}>
            {open ? <ChevronDown aria-hidden="true" /> : <ChevronRight aria-hidden="true" />}
            <span className={`review-status review-${file.status}`}>
              <span aria-hidden="true">{file.status === "added" ? "A" : file.status === "deleted" ? "D" : "M"}</span>
              <span className="visually-hidden">{file.status}</span>
            </span>
            <span className="review-path">
              {showRepo && <span className="review-repo">{repoName(file.repo)}/</span>}
              {file.path}
            </span>
            {!file.binary && (
              <span className="review-counts">
                <span className="review-add">+{counts.added}</span> <span className="review-del">−{counts.removed}</span>
              </span>
            )}
          </button>
        </Tooltip>
        <HunkTools shown disabled={disabled} what="this file" onAct={(action) => onAct(`file:${file.id}`, action)} />
      </div>
      <div id={bodyId} className="review-file-body" hidden={!open}>
        {file.binary ? (
          <EmptyState className="compact" title="Binary or large file" body="Accept or reject it whole." />
        ) : (
          file.hunks.map((hunk) => (
            <HunkView key={hunk.id} hunk={hunk} disabled={disabled} onAct={(action) => onAct(hunk.id, action)} />
          ))
        )}
      </div>
    </li>
  );
}

function HunkView({ hunk, disabled, onAct }: { hunk: ReviewHunk; disabled: boolean; onAct: (action: HunkAction) => void }) {
  return (
    <div className="review-hunk">
      <div className="review-hunk-header">
        {/* The header wraps (review.css), so it is never cut short. */}
        <code>{hunk.header}</code>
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

/** Accept and Reject of a file or a change. `shown`: always drawn (a file's); else they show with their row. */
function HunkTools({ shown, disabled, what, onAct }: { shown?: boolean; disabled: boolean; what: string; onAct: (action: HunkAction) => void }) {
  const tool = shown ? "row-tool row-tool-shown" : "row-tool";
  return (
    <span className="review-tools">
      <IconButton
        icon={Check}
        size="sm"
        className={tool}
        disabled={disabled}
        onClick={() => onAct("accept")}
        label={`Accept ${what}`}
        tooltip={`Accept ${what}: keep it and stop showing it`}
      />
      <IconButton
        icon={Undo2}
        size="sm"
        variant="danger"
        className={tool}
        disabled={disabled}
        onClick={() => onAct("reject")}
        label={`Reject ${what}`}
        tooltip={`Reject ${what}: revert it in the working tree`}
      />
    </span>
  );
}

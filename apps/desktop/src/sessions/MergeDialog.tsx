// The merge dialog (`session.merge`): what merging a branch back into its source would change,
// from the daemon's dry run, with Merge and "Archive the branch after merging". Nothing is written
// until Merge; the daemon refuses on any conflict.

import { useState } from "react";

import { Dialog } from "../components/Dialog";
import { Notice } from "../components/Notice";
import { canMerge, mergeOutcome } from "./merge";
import type { SessionMergeResult } from "@imperium/protocol";

export function MergeDialog({
  branchTitle,
  result,
  error,
  busy,
  onMerge,
  onClose,
}: {
  branchTitle: string;
  /** The dry run, then the merge's own result; `null` while the dry run is being made. */
  result: SessionMergeResult | null;
  /** Why the daemon refused (a turn is running, the branch has no base). */
  error: string | null;
  busy: boolean;
  onMerge: (archiveBranch: boolean) => void;
  onClose: () => void;
}) {
  const [archive, setArchive] = useState(false);
  const outcome = result ? mergeOutcome(result) : null;
  const done = result?.merged === true;
  return (
    <Dialog
      label="Merge branch"
      title={`Merge “${branchTitle}” into its source`}
      onClose={onClose}
      notice={error ? <Notice tone="danger">{error}</Notice> : undefined}
      footer={
        <>
          <button type="button" className="ghost" onClick={onClose}>
            {done ? "Close" : "Cancel"}
          </button>
          {!done && (
            <button type="button" className="primary" disabled={busy || !canMerge(result)} onClick={() => onMerge(archive)}>
              Merge
            </button>
          )}
        </>
      }
    >
      {outcome ? (
        <>
          <Notice tone={outcome.tone}>{outcome.headline}</Notice>
          {outcome.repos.map((repo) => (
            <section key={repo.repo}>
              <h4>{repo.repo}</h4>
              <ul>
                {repo.lines.map((line) => (
                  <li key={line}>{line}</li>
                ))}
              </ul>
            </section>
          ))}
          {!done && (
            <label>
              <input type="checkbox" checked={archive} onChange={(event) => setArchive(event.target.checked)} /> Archive the branch
              after merging
            </label>
          )}
        </>
      ) : (
        !error && <p className="muted">Working out what would change…</p>
      )}
    </Dialog>
  );
}

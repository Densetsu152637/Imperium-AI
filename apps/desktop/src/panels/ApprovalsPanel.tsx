// Requests from unattended work (schedules, auto-fix) waiting for the user's yes or no. One the
// daemon took back unanswered loses its buttons and shows why, until dismissed.

import { describeOutcome } from "@imperium/client";
import { ApprovalCard, EmptyState } from "@imperium/ui";

import type { ApprovalItem } from "../sessions/approvals";

export function ApprovalsPanel({
  approvals,
  onRespond,
  onDismiss,
}: {
  approvals: ApprovalItem[];
  onRespond: (id: number, approve: boolean) => void;
  onDismiss: (id: number) => void;
}) {
  if (approvals.length === 0) {
    return <EmptyState className="compact" title="Nothing to approve" body="Requests that need your yes or no appear here." />;
  }
  return (
    <ul className="approvals">
      {approvals.map((approval) =>
        approval.withdrawn === undefined ? (
          <ApprovalCard key={approval.id} approval={approval} onRespond={onRespond} />
        ) : (
          <li key={approval.id} className="approval-card-item">
            <ApprovalCard
              kind={approval.kind}
              summary={approval.summary}
              command={approval.text}
              answered="closed"
              decisionText={describeOutcome({ decision: "withdrawn", withdrawnReason: approval.withdrawn })}
            />
            <button type="button" className="ghost small" onClick={() => onDismiss(approval.id)}>
              Dismiss
            </button>
          </li>
        ),
      )}
    </ul>
  );
}

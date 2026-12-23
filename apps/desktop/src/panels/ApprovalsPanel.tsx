// Requests from unattended work (schedules, auto-fix) waiting for the user's yes or no. One the
// daemon took back unanswered loses its buttons and shows why, until dismissed. A request of a
// session whose harness has tools of its own says what those can do, before the user answers.

import { describeOutcome } from "@imperium/client";
import { ApprovalCard, EmptyState } from "@imperium/ui";

import { toolEffectsScope } from "../components/ToolEffectsNote.tsx";
import type { ApprovalItem } from "../sessions/approvals";
import type { ToolEffects } from "../sessions/toolEffects";

export function ApprovalsPanel({
  approvals,
  onRespond,
  onDismiss,
  effectsOf,
}: {
  approvals: ApprovalItem[];
  onRespond: (id: number, approve: boolean) => void;
  onDismiss: (id: number) => void;
  /** What the tools of the asking agent's harness can do; undefined for a request of no session, or when it runs none. */
  effectsOf?: (approval: ApprovalItem) => ToolEffects | undefined;
}) {
  if (approvals.length === 0) {
    return <EmptyState className="compact" title="Nothing to approve" body="Requests that need your yes or no appear here." />;
  }
  return (
    <ul className="approvals">
      {approvals.map((approval) =>
        approval.withdrawn === undefined ? (
          <ApprovalCard
            key={approval.id}
            as="li"
            kind={approval.kind}
            summary={approval.summary}
            command={approval.text}
            scope={toolEffectsScope(effectsOf?.(approval))}
            onAllow={() => onRespond(approval.id, true)}
            onDeny={() => onRespond(approval.id, false)}
          />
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

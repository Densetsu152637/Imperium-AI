// Requests from unattended work (schedules, auto-fix) waiting for the user's yes or no.

import type { ApprovalInfo } from "@imperium/protocol";

import { ApprovalCard, EmptyState } from "@imperium/ui";

export function ApprovalsPanel({
  approvals,
  onRespond,
}: {
  approvals: ApprovalInfo[];
  onRespond: (id: number, approve: boolean) => void;
}) {
  if (approvals.length === 0) {
    return <EmptyState className="compact" title="Nothing to approve" body="Requests that need your yes or no appear here." />;
  }
  return (
    <ul className="approvals">
      {approvals.map((approval) => (
        <ApprovalCard key={approval.id} approval={approval} onRespond={onRespond} />
      ))}
    </ul>
  );
}

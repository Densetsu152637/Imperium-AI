// One request from unattended work (a schedule, auto-fix) waiting for the user's yes or no.

import { Check, X } from "lucide-react";

import type { ApprovalInfo } from "@imperium/protocol";

import { Badge } from "./Badge.tsx";

export function ApprovalCard({
  approval,
  onRespond,
}: {
  approval: Pick<ApprovalInfo, "id" | "kind" | "summary">;
  onRespond: (id: number, approve: boolean) => void;
}) {
  return (
    <li className="approval">
      <p>
        <Badge>{approval.kind}</Badge> {approval.summary}
      </p>
      <div className="approval-actions">
        <button className="primary small" onClick={() => onRespond(approval.id, true)}>
          <Check aria-hidden="true" /> Approve
        </button>
        <button className="ghost small" onClick={() => onRespond(approval.id, false)}>
          <X aria-hidden="true" /> Decline
        </button>
      </div>
    </li>
  );
}

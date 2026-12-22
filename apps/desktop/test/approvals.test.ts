// The Approvals panel's list (src/sessions/approvals.ts). Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { ApprovalInfo } from "@imperium/protocol";

import { waitingApprovals, withdrawApproval } from "../src/sessions/approvals.ts";

const asked = (id: number): ApprovalInfo => ({ id, kind: "tool", summary: `request ${id}`, requested_at: "2026-01-01T00:00:00Z" });

test("a withdrawn request can no longer be answered and keeps its reason", () => {
  const after = withdrawApproval([asked(1), asked(2)], { id: 1, reason: "the program waited too long for approval" });
  assert.deepEqual(waitingApprovals(after).map((approval) => approval.id), [2]);
  assert.equal(after[0].withdrawn, "the program waited too long for approval");
  assert.equal(after[1].withdrawn, undefined);
});

test("a withdrawal of a request that is not listed changes nothing", () => {
  assert.deepEqual(withdrawApproval([asked(1)], { id: 9, reason: "x" }), [asked(1)]);
});

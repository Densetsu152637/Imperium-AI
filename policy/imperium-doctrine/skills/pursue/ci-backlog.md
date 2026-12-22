# CI backlog in Pursue check-ins

Role: root. Lane: core. Load when deciding how to handle queued CI in a pursued goal.

The [check-in report](check-in.md) flags the saved GitHub Actions queue when more than 10 runs
were queued or the oldest observed run was created more than 30 minutes before collection.
`collect --backlog-queued` (1 to 50, the most the queue query can show exceeded) and
`collect --backlog-minutes` set those thresholds for the saved
snapshot. Counts equal to the limits leave the corresponding threshold clear.

The report groups observed runs by numeric workflow ID. The age measures time since GitHub
recorded run creation. A rerun or a run that changed status can have a different queue-entry
time. GitHub's workflow queue gives no runner assignment or queue reason. A missing timestamp
keeps a known count and any known age lower bound. A list at the query limit is a lower bound.
Stale snapshots show values at observation and withhold proposals. [CI merge gates](../ci-and-hardware/native-os-ci.md)
and the project's branch requirements still apply.

## Optional queue context

Supply `collect --backlog-json <absolute path>` for owner-reviewed proposals. Use an object
with `schema` set to `doctrine-pursue-backlog/1`, the exact `session` and GitHub `repo`,
`observedAt` in epoch milliseconds, optional `hostedOnly`, and up to 51 entries in `runs`.
Supply timestamps for the evidence you verified. Collection matches context to the repository
and queued run ID, workflow ID, run number and head SHA. Both observations must be at most two
minutes old. The report retains that limit for proposals when a longer display threshold applies.

| Field per run | Accepted evidence |
| --- | --- |
| `id`, `workflow`, `number`, `sha` | Positive numeric IDs and run number plus the full 40-hex head SHA |
| `changeClass`, `securityBoundary`, `promotion` | `feature` or `maintenance`, and booleans for boundary changes and release or tag promotion |
| `affectedOnly`, `affectedOnlySafe` | Booleans for the queued run's coverage and whether narrowing PR checks demonstrably preserves every required check |
| `jobFamilies` | 1 to 16 entries, each with a unique `family` ID and `plannedOs` and `requiredOs` arrays of `linux`, `windows`, and `macos`. Include all required OS legs, including branch protection |
| `queueReason` | Optional verified reason, one of `runner capacity`, `concurrency`, or `approval` |
| `replacement` | Optional verified newer run of the same workflow and branch or PR, with `id`, `workflow`, `number`, `sha`, and `coversRequiredChecks: true` |
| `local` | Optional `kind` of `script build`, `script test`, or `GPU model`, a policy-matching `environment` ID, an `authorized` boolean for that run, and `checks`, 1 to 16 unique check IDs to name in the local plan |

Report proposals rely on active, applicable owner decisions. For integration work,
`ci.affectedOnly: true` allows a proposal to narrow PR checks only with verified coverage.
`ci.macosOnlyOnPromotion: true` permits deferring macOS only when every job family keeps its
required OS legs, and every family that plans macOS keeps the `ci.experimentalOs` minimum. Security-boundary and promotion work retain
all OS coverage. Active `ci.securityOs` can add OS legs to the integration boundary floor.
Replacement proposals require explicit supersession evidence. A newer number or different
SHA alone cannot establish supersession.

Local proposals require `hostedOnly: false`, explicit per-run authorization, and applicable
`local.environment` and `local.requireLocks` owner decisions. For a script build or test,
an active owner override that turns off build and test locks waives the Doctrine-managed lease.
GPU model work requires both `gpu` and `vram` in `local.requireLocks`. Host-enforced locks
and required hosted CI still apply. Historical ledger entries supply no active policy.

The report reads the saved snapshot and renders bounded observations. Root verifies the
live evidence and the owner decides whether to act. The report performs no networking,
cancellation, dispatch, lock acquisition, CI, or local execution.

# Usage accounting

Role: root. Lane: core. Load when: metrics, aggregation or numeric budgets are requested, for the timing and token report on substantial tasks, at the close of a substantial task (cost review), or when a usage reading shows a binding weekly window at 95% or more (end-of-week cleanup).

- Use actual exposed telemetry; state scope (prompt, goal, session or leaf), source and checkpoint. Never label goal usage as session usage.
- Include tool/wait time without summing concurrent durations. Aggregate each leaf's record once; do not add cumulative snapshots or recount cached/reasoning tokens.
- Quotas, context capacity, word counts and estimates are not token usage. If telemetry is absent, say so once. Only the root reports overall totals; children give local metrics only when requested.

## Root timing and token report

For substantial tasks or an explicit accounting request, report readily available measured elapsed time/token/subagent usage with scope. Routine responses need no metrics footer. Apply the rules above when collecting/aggregating metrics or enforcing a numeric budget.

## Close-time cost review

At the close of a substantial task, review cost only from what host telemetry exposes ([Claude Code](${CLAUDE_PLUGIN_ROOT}/guides/host-adapters.md#telemetry-and-usage)): window percentage deltas between readings, leaf counts by tier, and tokens where a leaf result returns them. Per-leaf cost is not exposed; do not estimate it.

- Flag leaves dispatched at a tier above their work shape ([tier selection](${CLAUDE_PLUGIN_ROOT}/skills/dispatch/model-and-effort.md#tier-selection)) and critic rounds that returned no findings.
- A pattern seen across tasks becomes a lesson candidate under [learning](${CLAUDE_PLUGIN_ROOT}/learning/README.md#capturing-candidates); a single occurrence goes in the timing and token report only.

## End-of-week cleanup

Run `node scripts/week-survey.mjs --repo <checkout> --memory-index <MEMORY.md> --process-record <file>` first (options in `scripts/week-survey/README.md`): it reports steps 3, 4 and 5's inputs read-only, and deletes, pushes and stops nothing. A section given no flag reads `not-given`, so pass all three. Do the steps by hand only when it cannot run.

Root reads usage telemetry ([Claude Code](${CLAUDE_PLUGIN_ROOT}/guides/host-adapters.md#telemetry-and-usage)) when it sets the [agent pool](${CLAUDE_PLUGIN_ROOT}/skills/dispatch/pool.md) cap and at each checkpoint update. When a reading shows a binding weekly window at 95% or more but below 100%, do this once per weekly period. A binding weekly window is the all-models weekly window, or the per-model weekly window of root's own model; a per-model window of a model only leaves use just removes that model from dispatch (choose another tier under [model and effort selection](${CLAUDE_PLUGIN_ROOT}/skills/dispatch/model-and-effort.md#model-and-effort-selection)) (record the window's `resetsAt` in the checkpoint so a later reading in the same period does not repeat it); never for the 5-hour window, and not at 100% (the session then runs on usage credits or is stopped):

1. Tell the user once: weekly usage is at N%, resetting at <time>, so the session is pruning itself before the limit stops it.
2. Finish or checkpoint the current step instead of starting new work. Spawn no new leaves except the review-gate critic (`doctrine:review-gates`) for work about to be published; let running leaves finish and accept or record their results.
3. Commit finished work. Push only work whose review gates have passed, under `doctrine:git-publication`; keep the rest committed locally and list it as unreviewed in the handoff. Then reconcile worktrees under `doctrine:worktrees` (Safe cleanup).
4. Stop the processes root and its leaves started ([process cleanup](${CLAUDE_PLUGIN_ROOT}/AGENTS.md#process-cleanup)); close out finished tasks and remove scratch files that are not handoff evidence.
5. Prune the persistent memory under [persistent memory](${CLAUDE_PLUGIN_ROOT}/skills/recovery/SKILL.md#persistent-memory) (skill `doctrine:recovery`), so the next period starts from current entries. Run `workflow memory-prune` for the per-entry check at period start or at 50 entries, not at the 95% point; when it has not run, do this step by hand.
6. Update the checkpoint as a handoff: state, open items and the exact next step, so the work resumes after the weekly reset.
7. Then stop, unless the user asks to continue; their instruction overrides this section.

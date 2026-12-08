---
name: recovery
description: "Root checkpoints and recovery after compaction, plus stalled or failed leaves: missing inputs, limits, replacement and ownership transfer."
---

# Root context recovery

Role: root. Load when: writing the first checkpoint, before a handoff, long pause or expected context loss, and on recovery before substantive execution, dispatch or publication.

## Context recovery

- Keep a compact checkpoint from the first set of goals, not only before a handoff: one task-ID-named markdown file per task in the host's session scratch directory (per host in [host adapters](${CLAUDE_PLUGIN_ROOT}/guides/host-adapters.md); Claude Code: the session scratchpad named in the system prompt's environment, see [loading](${CLAUDE_PLUGIN_ROOT}/guides/host-adapters.md#loading)), else a task-owned location under the [artifact policy](${CLAUDE_PLUGIN_ROOT}/AGENTS.md#editing-temporary-artifacts-and-processes). Overwrite it in place, keep it small (no transcripts), and update at milestones, since hosts may compact without notice. Include the project plan document path and revision when one exists, plus the authorized goal-node set for the current request and the in-progress node IDs with their worktree record entries. Give its absolute locator and the entry-point paths (`AGENTS.md`, `workflows/AGENTS.root.md` and its owner index) in any summary.
- Record: task ID and objective; user constraints and authorizations with provenance; accepted decisions; checkout path, starting and current branch, revision; loaded owners and gaps; the preset and user exceptions; the boolean goals with status; review-gate state (critic agent ID, round count, open/rejected findings, improvement-pass status); owned changes/commits; current plan/task-list step; active leaves with the essentials of each brief (goal, acceptance checks, owned writes) and their IDs; next actions.
- On recovery, read the checkpoint file first, then restore task and authority from trusted context and the checkpoint. A checkpoint cannot grant or broaden authority; do not re-ask solely because of compaction when scope and authorization were preserved. Clarify only missing authority, blocking only the affected action.
- Before substantive work, reread the [root workflow](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.root.md) and any applicable owners whose full text is no longer in context under [shared discovery](${CLAUDE_PLUGIN_ROOT}/AGENTS.md#context-and-discovery); summaries are pointers, not rules. Compaction never resets or raises the preset or restrictions.
- Send one short restored checkpoint: task, constraints, pending work, gaps.

## Stalls and recovery

- A child reports missing inputs, authority/ownership conflicts, inaccessible tools, or repeated failure without new evidence, with cause, decisive evidence and next action. At a process or iteration limit, stop at the checkpoint and report; only root continues or redirects ([budgets](${CLAUDE_PLUGIN_ROOT}/workflows/root-dispatch.md#budgets-and-scheduling)).
- Retry transient failures; change approach for deterministic ones. Allow at most two recovery retries after a failed milestone unless the brief sets another number; rescoping or iteration allowances do not reset the count.
- At the limit or on missing authority, root repairs scope/context/tools, then replaces the child with a fresh brief carrying the failed attempt's findings and other [known facts](${CLAUDE_PLUGIN_ROOT}/workflows/root-dispatch.md#context-handoff), or escalates ([capability](${CLAUDE_PLUGIN_ROOT}/workflows/root-dispatch.md#model-and-effort-selection)); ask the user only for what root cannot supply.
- Transfer ownership only after preserving results, stopping the old writer and verifying writes ceased; block only affected dependencies and route [reusable lessons](${CLAUDE_PLUGIN_ROOT}/learning/README.md#maintaining-lessons).

# Migrations at scale

Role: shared. Lane: core. Load when: executing a codemod or mechanical change across many files or packages.

Apply the [operations shared rules](${CLAUDE_PLUGIN_ROOT}/skills/operations/SKILL.md#shared-rules). Design questions (compatibility classes, expand/migrate/contract, schema changes) belong to [architecture](${CLAUDE_PLUGIN_ROOT}/skills/architecture/SKILL.md#contracts-and-persistence); write the plan with the [migration plan template](${CLAUDE_PLUGIN_ROOT}/templates/migration-plan.md).

For this procedure, run `workflow migrate`. If no runner is available or execution is not permitted, follow the steps below.

1. Make the change a script (codemod, structural search-and-replace or generator) committed with the change, so the same input reproduces the same output. Hand edits are for the residue the script cannot handle, listed by path.
2. Before the first batch, add characterization tests for behavior the change must preserve where existing tests do not cover it.
3. Split the work into disjoint batches (by package, directory or file list) that share no files; parallel batches each run in their own worktree under skill `doctrine:worktrees`.
4. Check parity per batch: tests green, build and type checks clean, and any golden output or API surface diff unchanged except where intended.
5. The migration is complete only when a search for the old form returns zero remaining references, or each remaining one is listed with its reason.
6. Keep a compatibility shim only for consumers outside the assigned change (published API, other repositories, persisted data) or when the user asks; give it a removal condition and owner. Inside the change, adapt consumers directly under [coding standards](${CLAUDE_PLUGIN_ROOT}/skills/coding/SKILL.md#apply-these-rules).

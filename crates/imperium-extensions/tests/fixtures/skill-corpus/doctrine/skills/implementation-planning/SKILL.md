---
name: implementation-planning
description: Root only. Plan pickup at intake, dependency-graph plan documents, node table, consolidation and completion.
---

# Root implementation planning

Role: root. Load when: substantial vague implementation prompts, explicit multi-component planning (including planning-only work), or intake for implementation work in a project whose plan document covers the request ([pickup](#pickup)).
Workers receive their node excerpt and the plan document path; they do not load this file.

## Implementation planning

Root does the routing discovery, analysis and design it can hold in its own context, and delegates breadth discovery or independent design questions when that [pays](${CLAUDE_PLUGIN_ROOT}/workflows/root-delegation.md#delegation-default). It integrates the results into a dependency-graph plan document proportional to the task, detailed enough that implementation agents need not repeat design work.

- Define the [goals](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.root.md#goals) first and record them in the plan, with intended outcome, scope, assumptions, and relevant paths. Resolve implementation decisions and interfaces directly, or delegate an independent question that needs breadth research or a clean-context opinion.
- The plan of record is a [plan document](#plan-document) in the consuming project, not commentary or the host task list. Built-in planning/progress APIs track progress only. Do not enter a mode requiring a separate approval turn merely to record the plan.
- Plan as a dependency graph (DAG) of work nodes, not a numbered sequence: assign each node ownership, deliverables, and acceptance checks drawn from the goals, and add an edge only for a hard dependency. Pass each agent its node excerpt, the plan document path and revision, and assumptions through the [assignment contract](${CLAUDE_PLUGIN_ROOT}/guides/subagent-coordination.md#assignment-and-result-contracts).
- Hard dependencies only: a node depends on another when it consumes that node's output, interface or decision, or when both would write the same owned paths (add an edge or merge them). No edges for convenience or presentation order. The graph must be acyclic; a cycle means the split is wrong, so merge the nodes or extract the shared contract into its own upstream node.
- `done` means accepted by root and integrated into the integration branch that dependents start from, so a dependent's base includes it. A node that is only ready for review is not `done`.
- Ready is derived, not stored: a `pending` node whose dependencies are all `done`, within the current request's goal nodes and their ancestors. Other nodes (for example consolidated roadmap items) stay `pending` until the user authorizes them.
- Root dispatches the whole ready set in parallel within the [agent pool](${CLAUDE_PLUGIN_ROOT}/workflows/root-dispatch.md#agent-pool) cap and, whenever a node finishes, recomputes the ready set and starts newly ready nodes immediately, with no wave barriers. Dispatch remains subject to [worktree admission](${CLAUDE_PLUGIN_ROOT}/guides/git-worktrees.md#parallel-work-and-worktrees) and exclusive-resource serialization under [budgets and scheduling](${CLAUDE_PLUGIN_ROOT}/workflows/root-dispatch.md#budgets-and-scheduling): a node deferred for overlap stays ready, queued behind the node it conflicts with, and each running node needs its worktree record entry.
- When slots are scarce, prefer nodes on the critical path (longest dependency chain to the goals, by node count unless nodes carry estimates), then nodes that unblock the most dependents.
- Failure: dependents of a `blocked` node are not ready. A stopped or failed `in progress` node returns to `pending` (with handoff notes) or becomes `blocked` (with reason); independent branches continue.
- Make integration points explicit join nodes that depend on the streams they combine. A join node is root-executed integration plus its cross-stream checks, unless it has its own deliverable; then a leaf builds it after root integrates its inputs.
- Split a node too large for one leaf into sub-nodes in the same graph; its dependents then depend on the relevant sub-nodes or a join node. Roadmap-scale items may stay coarse nodes and be refined into sub-nodes when they become near-ready.
- An ordinary plan is ready to execute under the user's existing authorization: implement or delegate the authorized nodes (the request's goal nodes and their ancestors) in the same turn, updating the document as each completes; nodes left incomplete stay documented for future agents. Planning-only work ends with the committed plan document. This is not actual user approval and does not bypass higher-priority instructions, mandatory host approvals, or unanswered material clarification.
- When the [plan gate](${CLAUDE_PLUGIN_ROOT}/workflows/root-review.md#gates) triggers, the plan passes it before implementation nodes are dispatched.
- Infer routine reversible choices; ask only for blocking missing scope, information, or authority, and continue independent authorized work. Revise the plan, goals (stating the revision), and affected briefs when material evidence changes decisions, dependencies, or acceptance.

## Plan document

- Location: the project's established plans location if any, else `docs/plans/<topic-slug>.md`. One document per workstream or topic, not per session. Use the [dependency-graph plan template](plan-template.md).
- Header: goals, scope and non-goals, assumptions, relevant paths, related docs, last-updated revision.
- Node table directly under the header: `| ID | Status | Depends on | Owner | Paths |`, one row per node. It is the single authoritative store for status (`pending` | `in progress` | `done` | `blocked` with reason) and edges; node IDs are stable short IDs (`N1` or a slug), never renumbered or reused.
- Node bodies (`## Node <ID>: <name>`) hold what a fresh agent with no conversation history needs: objective, edge notes (what each dependency consumes: interface, artifact or decision), acceptance checks (boolean goals with a verifying command), outcome (commit SHA or evidence), and handoff notes (decisions, gotchas, open questions). They never repeat status or edges.
- A `## Dependency graph` section holds a Mermaid `graph TD` (or plain edge list) derived from the node table, plus the ready set and critical path as a non-authoritative snapshot; update it with the table and recompute the snapshot from the table at pickup, never trusting it.
- Root (or the assigned plan owner) is the single writer. Workers report outcomes; root updates the node table and outcome at each node transition and commits the plan document with the task's commits under [git usage](${CLAUDE_PLUGIN_ROOT}/guides/git-usage.md#branches-and-commits).

## Consolidation

Before writing, search existing plan documents and related project docs (architecture or decision records, roadmap/TODO, `docs/`).

- If a plan already covers the scope, update it instead of creating another. Merge overlapping plans into one and replace or remove the redundant ones.
- Roadmap/TODO items become nodes with edges under the same hard-dependency rule; carry their order only as edges, not numbering.
- Link existing docs rather than duplicating their content.
- Resolve conflicts with existing docs explicitly: state which wins and update the stale one.

## Pickup

At intake for implementation work in a project, check the plan location for a plan covering the request. If found, resume instead of re-planning: re-verify the recorded state against the repo, read the node table and compute the ready set for the current request (goal nodes and their ancestors), then read only the bodies of ready and `in progress` nodes. Mark the nodes root starts `in progress` (all ready nodes up to the agent pool cap, subject to worktree admission, not only the first), and consolidate any new scope as new nodes and edges in the same document.

## Completion

When every node is `done`, fold durable decisions and behavior into the project's lasting docs under [documentation alignment](${CLAUDE_PLUGIN_ROOT}/guides/coding-standards.md#documentation-alignment), then delete the plan document (git history keeps it) unless the project's convention keeps completed plans.

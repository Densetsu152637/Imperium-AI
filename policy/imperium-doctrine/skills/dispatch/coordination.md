# Subagent coordination

Role: root. Lane: core. Load when: constructing a brief or manifest, or reusing a worker.

Owns brief and manifest construction and worker reuse. A leaf's loading, checkpoint and return duties live in the [leaf entrance](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.leaf.md). [Root dispatch](${CLAUDE_PLUGIN_ROOT}/skills/dispatch/SKILL.md) owns dispatch; use skill `doctrine:recovery` (Stalls and recovery) only for its triggers.

## Assignment and result contracts

- After discovery, supply an explicit [brief](${CLAUDE_PLUGIN_ROOT}/templates/subagent-brief.md): compact for bounded work with stable inputs, expanded for multiphase work, replacement, cross-stream integration or consequential uncertainty. Include the relevant node excerpt (with its dependency edges and consumed interfaces) and path of the plan document (`doctrine:implementation-planning`), decisions and dependencies; on updates send changes only.
- Peers: when leaves that run at the same time share an interface, files or a review loop, list each one's peers in its brief (name or ID, profile, owned scope) and add [peer messaging](../../guides/peer-messaging.md) to its manifest; otherwise give no peers. Read the peer exchanges each result records, and decide every reported agreement that changes an interface, ownership or scope before integrating work that relies on it. A host without peer messaging relays through root: forward a message a result addresses to its peer, or decide it.
- Idle burn: a leaf blocked on an external wait hands back once as `blocked` and stops ([leaf rule](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.leaf.md#execution-and-return)); root resumes it when the wait clears. Say so in the brief.
- Every handoff uses the [result schema](${CLAUDE_PLUGIN_ROOT}/templates/subagent-result.md) under the leaf's [return duties](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.leaf.md#execution-and-return): `ready for review` from the leaf, `accepted` recorded only by root after checking it. Choose compact or expanded per the brief rule above; resume a stopped leaf only by reuse.

## Instruction manifest

- Give exact owner paths relative to an explicit absolute root, with role/domain labels and section names, per the [context handoff](${CLAUDE_PLUGIN_ROOT}/skills/dispatch/SKILL.md#context-handoff). Never include [personality](${CLAUDE_PLUGIN_ROOT}/personalities/README.md) files.
- Hosts load [AGENTS.md](${CLAUDE_PLUGIN_ROOT}/AGENTS.md), which routes every leaf to the [leaf entrance](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.leaf.md); do not list either. The manifest names only the profile file and the sections the goal triggers from the [leaf index](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.leaf.md#leaf-index) ([validation rules](${CLAUDE_PLUGIN_ROOT}/guides/validation.md#shared-validation-rules) for leaves that change files or run checks, plus one domain or Git section). Name sections, not whole files; read-only leaves need no Git mutation rules. Omitting an untriggered owner is the token budget, not a gap.
- Complete unchanged authoritative text in the recipient's context counts as loaded under [shared loading rules](${CLAUDE_PLUGIN_ROOT}/AGENTS.md#context-and-discovery); paths and the parent's claim do not.

## Context lifecycle

- Reuse a leaf for related follow-ups with compact deltas (including any new [known facts](${CLAUDE_PLUGIN_ROOT}/skills/dispatch/SKILL.md#context-handoff) root has learned since the last message), so it keeps its loaded owners; use fresh context for unrelated work.
- For PR work, keep the [recorded worker handles](../git-publication/SKILL.md#feature-pr-lifecycle) across rounds. Context size, compaction and idle time never change PR ownership. Send the same workers the new SHA, decisive findings or CI excerpts, and the next action. Host handles identify workers and task IDs track usage. When reuse and a safe recorded transfer are both unavailable, report the blocker and preserve the worktree. For unrelated work, use the ordinary recovery procedure.
- Before compaction, handoff or a long pause, keep resumable state in the record or a compact checkpoint, separate from [durable lessons](${CLAUDE_PLUGIN_ROOT}/learning/README.md). Root recovery: skill `doctrine:recovery` (Context recovery).
- Keep decisive excerpts and artifact paths, not full logs; integrate results by changed decisions, not echoed reports.

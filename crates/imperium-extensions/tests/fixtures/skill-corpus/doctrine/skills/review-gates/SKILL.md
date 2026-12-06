---
name: review-gates
description: "Root only. Review gates before closing non-trivial work or after writing a plan: critic brief, triage, improvement pass, self-check, learning (triage lesson candidates)."
---

# Root review

Role: root. Load when: before closing non-trivial implementation or refactor work, and after writing or revising a plan for it ([AGENTS.root.md](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.root.md#root-responsibilities) triggers).
Workers do not load this file; critics get the [critic profile](${CLAUDE_PLUGIN_ROOT}/profiles/AGENTS.critic.md) plus their brief.

## Gates

- Plan gate: after root writes or materially revises a [plan document](${CLAUDE_PLUGIN_ROOT}/workflows/root-planning.md#plan-document), or plans two or more dependent implementation leaves, and before dispatching implementation nodes, dispatch an independent critic, who also checks that edges are hard dependencies and the graph is acyclic. Status and outcome updates, and splitting a node without changing goals, external edges or acceptance, do not retrigger the gate; changes to goals, edges or acceptance do. Single-leaf work goes straight to the implementation gate.
- Implementation gate: before acceptance of non-trivial implementation or refactor work, after integration and validation evidence exist and before commit/push close-out, dispatch a critic on the final diff against the goals and validation evidence.
- Non-trivial is defined in [goals](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.root.md#goals); scale the critic's scope to the artifact.
- Gates complement, not replace, [validation](${CLAUDE_PLUGIN_ROOT}/guides/validation.md#shared-validation-rules) and domain-mandated critique. Skip them for trivial direct answers and work with no plan or implementation artifact.

## Critic brief

- A leaf with Profile: critic, fresh context (never a fork or inherited history), and never the agent that authored the artifact.
- The brief carries only the artifact (plan document path and revision, or diff range/commit), the boolean [goals](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.root.md#goals), scope and non-goals, relevant paths, and validation evidence locators. Omit root's rationale and preferred conclusions to avoid anchoring.
- Ask for findings that could change acceptance, each with location, impact, confidence, and smallest fix or check, per the critic profile.
- Model: Specialist by default; Frontier only when the artifact changes security boundaries, persistence or migrations, public interfaces, concurrency or irreversible operations, or a Specialist critic already missed an accepted defect, per [model and effort selection](${CLAUDE_PLUGIN_ROOT}/workflows/root-dispatch.md#model-and-effort-selection).

## Agent pool

The gate critic does not count toward the session subagent cap ([agent pool](${CLAUDE_PLUGIN_ROOT}/workflows/root-dispatch.md#agent-pool)), including its reuse rounds and any fresh-context replacement. The exclusion covers no other critic. At most one gate critic runs at a time: a replacement starts only after the prior critic has finished or been stopped. User no-subagent instructions and host limits still apply; if the spawn is denied because the usage gate is closed, use the [self-check](#self-check) and say so.

## Triage

- Root records each finding as accepted (fix it or assign the fix) or rejected with an evidence-backed reason; preferences may be declined without evidence. Implementation-gate fixes and adopted improvements go to the same implementer by reuse (it counts toward the agent pool); plan-gate revisions stay with the plan's [single writer](${CLAUDE_PLUGIN_ROOT}/workflows/root-planning.md#plan-document). Use a fresh implementer only if the original is unavailable or the work needs a different profile.
- After revisions, resubmit the revised artifact to the same critic by reuse, for a delta review. Repeat while rounds keep producing accepted acceptance-changing findings.
- Stop when: (a) a round returns no open finding that could change acceptance (converged); (b) a round yields no newly accepted finding, or findings repeat or oscillate (no progress); or (c) a budget or allowance, a closed usage gate or a user limit is reached.
- There is no fixed round limit; preferences never extend the triage loop and go to the [improvement pass](#improvement-pass) instead. Every third round (triage and improvement rounds counted together), tell the user the rounds so far, findings and improvements accepted, and what remains open.
- If the reused critic appears anchored on its earlier findings, a new artifact revision may earn one fresh-context critic.
- On (b) or (c) with open acceptance-changing findings, or a rejected acceptance-changing finding the critic maintains after root's rebuttal, report them to the user as blockers or open risks with both positions; never drop them silently or vote them away.
- The final report lists gate outcomes briefly: rounds, accepted/rejected counts, open items.

## Improvement pass

- Starts only when a gate's triage stops on (a) convergence, never on no-progress or limits. Reuse the same critic. Skip it for mechanical edits and for docs-only artifacts that carry no behavioural rules (policy and instruction text does carry them) unless the user asks.
- The critic returns at most 3 ranked in-scope improvements to the already-sound artifact (e.g. robustness, failure handling, simplicity, testability, risky assumptions, maintainability), each with expected benefit, cost, added risk, and smallest change and check. It lists out-of-scope suggestions separately, judged against the brief's scope and non-goals; they do not count toward the 3.
- Root adopts in-scope suggestions whose benefit outweighs cost and declines the rest with a reason. Out-of-scope suggestions are never adopted; collect them for the user.
- Apply adopted improvements: plan gate, into the plan document or the plan as stated to the user; implementation gate, implemented (by root or by assignment, per the [delegation default](${CLAUDE_PLUGIN_ROOT}/workflows/root-delegation.md#delegation-default)) and re-validated. Then resubmit. Each round the critic first checks the revision for acceptance-changing defects (any found return to [Triage](#triage), and the pass resumes once triage converges again), then proposes the next improvements.
- No fixed round limit beyond (iv). Stop when: (i) no more improvement: the critic returns no in-scope suggestion, none is worth adopting, or suggestions repeat declined ones or reverse adopted ones; (ii) scope convergence: only out-of-scope suggestions remain; (iii) a budget or allowance, a closed usage gate or a user limit is reached; or (iv) after one round, unless that round adopted a material improvement (behaviour, failure handling or interfaces) or the user asked for more. On (iii), validate or revert any applied but unvalidated improvement before close-out, and report it.
- Improvements never block acceptance. The final report lists adopted improvements, declined ones with reasons, and out-of-scope ones deferred to the user.

## Self-check

When a gate applies but no critic can be dispatched (a user no-subagent instruction, closed usage gate, host limits) or a dispatched critic fails to return, root runs a short self-check and discloses that the review was not independent:

- each goal met, with evidence
- consequential assumptions
- missing failure paths
- interface or compatibility breaks
- docs aligned ([documentation alignment](${CLAUDE_PLUGIN_ROOT}/guides/coding-standards.md#documentation-alignment))
- validation actually supports the claims

## Learning

At close, compare accepted findings with the [failure catalog index](${CLAUDE_PLUGIN_ROOT}/learning/failure-catalog.md#index). A finding matching an existing entry adds evidence to it; a recurring or costly avoidable pattern becomes a candidate lesson under [maintaining lessons](${CLAUDE_PLUGIN_ROOT}/learning/README.md#maintaining-lessons). One-off or preference findings are not recorded.

## Completion celebration

Only the root celebrates, once, a substantial verified completion (features, substantial refactors, difficult fixes, migrations) when a supported host tool and user preferences allow it. Never for routine lookups, small edits, subtasks, or partial/unverified work. Use the host's celebration control from [host adapters](${CLAUDE_PLUGIN_ROOT}/guides/host-adapters.md); tool absence/failure does not block reporting.

---
name: architecture
description: "Use when designing or reviewing architecture, interface contracts, API compatibility, schemas or migrations: alternatives, rollout, decision records, handoff."
---

# Agent Instructions: Architecture and Design Review Workflow

Role: shared. Lane: core. Load when: the task involves substantial design, interface boundaries, migrations or design review.

## Scope and inputs

Use this workflow for substantial technical design, interface boundaries, migrations, or review of consequential design choices, including comparison and migration plans before implementation. It owns design reasoning and decision records; [coding standards](${CLAUDE_PLUGIN_ROOT}/skills/coding/SKILL.md) own implementation conventions.

Assigned designers use the [architect profile](${CLAUDE_PLUGIN_ROOT}/profiles/AGENTS.architect.md).

- Establish the problem, requirements, non-goals, compatibility obligations, operational constraints, and measurable acceptance criteria. Identify accepted decisions and the owner of unresolved choices.
- Map the current architecture from actual sources (contracts, dependencies, data ownership, deployment boundaries); distinguish implemented behavior from aspirational documentation.
- Load [research](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.research.md), [data analysis](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.data-analysis.md), or [security review](${CLAUDE_PLUGIN_ROOT}/workflows/AGENTS.security.md) when the decision needs their methods; each scoped exception retains its own eligibility.

## Alternatives and decision

1. Compare a small set of viable alternatives, including retaining or minimally extending the current design, against the same requirements.
2. Describe contracts, invariants, dependency direction, ownership, failure handling, and concurrency boundaries. Specify versioning, rollout, migration, and rollback where they affect the design; inspect callers and consumers before changing a shared contract.
3. Resolve consequential uncertainty with the smallest useful prototype, measurement, contract check, or focused critique. Mark projected performance and cost as estimates until measured; do not build multiple full implementations merely to compare ideas.
4. Select the simplest viable design that meets the criteria. Record reasons, rejected alternatives, tradeoffs, unresolved risks, and revisit conditions. Escalate requirement changes to root rather than silently broadening scope.

## Contracts and persistence

Apply when a design changes a public interface, a wire or file format, or persisted data.

- Classify each interface change: compatible (additive, old clients unaffected), deprecating (old form still served, with a removal condition), or breaking (old clients fail). A breaking change needs a version boundary or a migration path and root's approval.
- Diff the schema or interface before and after (OpenAPI, protobuf, GraphQL, SQL or the type surface) and back each consumer obligation with a contract test that runs in CI.
- Justify each new index by the query it serves and its write and storage cost; name indexes that become unused.
- Change persisted data with expand, migrate, contract: add the new form alongside the old, move data and readers and writers to it, then remove the old form only after no reader depends on it. Each step is separately deployable and reversible until the contract step; executing a large migration follows [migrations](${CLAUDE_PLUGIN_ROOT}/skills/operations/migrations.md).

## Review and handoff

- Root adds an independent [critic](${CLAUDE_PLUGIN_ROOT}/profiles/AGENTS.critic.md) leaf for consequential assumptions, hidden coupling, failure paths, migration feasibility, and operational burden; the authoring leaf only reports where critique is needed. Preserve unsettled disagreements.
- Produce a concise decision record plus affected interfaces, compatibility/migration plan, dependency-ordered implementation slices, ownership, and validation criteria. Use diagrams only when they clarify.
- Validate design claims and prototype evidence under [shared validation](${CLAUDE_PLUGIN_ROOT}/guides/validation.md#shared-validation-rules). Design acceptance does not establish that the implementation works; hand implementation to the assigned editor and verify the integrated result separately.
- Set a bounded checkpoint under [shared execution defaults](${CLAUDE_PLUGIN_ROOT}/AGENTS.md#execution-defaults), or root scheduling (skill `doctrine:dispatch`) for delegated work. Stop when decision-relevant uncertainty is resolved or cannot be reduced within scope; name the exact remaining decision/input.

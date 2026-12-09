---
name: debugging
description: Use when investigating incorrect behavior, regressions, exceptions, intermittent failures or incidents, including diagnosis plans for application, test, build and container failures. Covers reproduction, hypothesis ledger, causal explanation, repair and recovery validation.
---

# Agent Instructions: Debugging and Incident Investigation Workflow

Role: shared. Load when: the task concerns incorrect behavior, regressions or incidents.

## Scope and inputs

Use this workflow for incorrect behavior, regressions, exceptions, intermittent failures, or incidents, including diagnosis plans for application, test, build, and container failures. It owns causal investigation; tool-specific guides supply command and environment procedures. [Coding standards](${CLAUDE_PLUGIN_ROOT}/guides/coding-standards.md) own implementation and the [validation guide](${CLAUDE_PLUGIN_ROOT}/guides/validation.md) owns shared evidence requirements.

Assigned investigators use the [debugger profile](${CLAUDE_PLUGIN_ROOT}/profiles/AGENTS.debugger.md).

- Establish expected and observed behavior, impact, affected versions/environments, reproduction inputs, and the first known failing and last known working states. Separate supplied reports from reproduced observations.
- Record the runtime/configuration and source revision; handle sensitive evidence under [environment configuration](${CLAUDE_PLUGIN_ROOT}/guides/environment-configuration.md#configuration-output).
- For an active incident, distinguish immediate containment from root-cause repair; record temporary mitigation, its limits, and the follow-up owner. Scope live-system actions through root; investigation does not grant production mutation authority.

## Investigation

1. Reproduce with the smallest representative case. If reproduction is unavailable, preserve evidence and label conclusions provisional.
2. Maintain a compact hypothesis ledger: candidate cause, supporting/contradicting evidence, discriminating check, and result.
3. Change one relevant factor at a time where practical. Preserve the failing evidence before changes and isolate mutable test resources under [Git usage](${CLAUDE_PLUGIN_ROOT}/guides/git-worktrees.md#parallel-work-and-worktrees).
4. For timing or concurrency failures, measure frequencies and timing; a single successful rerun does not establish an intermittent fix.
5. Use a bounded checkpoint under [shared execution defaults](${CLAUDE_PLUGIN_ROOT}/AGENTS.md#execution-defaults), or [root scheduling](${CLAUDE_PLUGIN_ROOT}/workflows/root-dispatch.md#budgets-and-scheduling) when dispatching leaves. Stop when the causal chain is supported, remaining hypotheses cannot change the repair, or access/budget prevents further discrimination. Use [recovery](${CLAUDE_PLUGIN_ROOT}/guides/subagent-recovery.md#stalls-and-recovery) for failed milestones; ordinary hypothesis experiments are not recovery retries.

## Repair and validation

- Return the causal explanation, evidence locators, rejected alternatives, and the smallest repair to the assigned implementer through root. Distinguish a workaround from a root-cause fix.
- Where feasible, demonstrate the failure on the old revision and success on the repaired revision with the same regression check, and validate adjacent failure paths under [shared validation](${CLAUDE_PLUGIN_ROOT}/guides/validation.md#shared-validation-rules).
- For incidents, verify recovery against the affected service behavior over the relevant observation window, including any residual mitigation. Report symptom resolution separately from certainty about the cause.
- Deliver reproduction steps, tested revisions/environment, experiment outcomes, root-cause confidence, repair/mitigation, and remaining uncertainty. Submit genuinely reusable lessons through [catalog maintenance](${CLAUDE_PLUGIN_ROOT}/learning/README.md#maintaining-lessons).

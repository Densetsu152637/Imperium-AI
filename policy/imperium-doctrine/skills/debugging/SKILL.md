---
name: debugging
description: "Use when investigating incorrect behavior, regressions, exceptions, intermittent failures or incidents, including build, test and container failures: reproduction, hypotheses, cause, repair, incident records."
---

# Agent Instructions: Debugging and Incident Investigation Workflow

Role: shared. Lane: core. Load when: the task concerns incorrect behavior, regressions or incidents.

## Scope and inputs

Use this workflow for incorrect behavior, regressions, exceptions, intermittent failures, or incidents, including diagnosis plans for application, test, build, and container failures. It owns causal investigation; tool-specific guides supply command and environment procedures. [Coding standards](${CLAUDE_PLUGIN_ROOT}/skills/coding/SKILL.md) own implementation and the [validation guide](${CLAUDE_PLUGIN_ROOT}/guides/validation.md) owns shared evidence requirements.

Assigned investigators use the [debugger profile](${CLAUDE_PLUGIN_ROOT}/profiles/AGENTS.debugger.md).

- Establish expected and observed behavior, impact, affected versions/environments, reproduction inputs, and the first known failing and last known working states. Separate supplied reports from reproduced observations.
- Record the runtime/configuration and source revision; handle sensitive evidence under [environment configuration](${CLAUDE_PLUGIN_ROOT}/skills/environment-configuration/SKILL.md#configuration-output).
- For an active incident, distinguish immediate containment from root-cause repair; record temporary mitigation, its limits, and the follow-up owner. Scope live-system actions through root; investigation does not grant production mutation authority.

## Investigation

Script-first: the [debug-failure workflow](../../workflows/debug-failure.js) runs this section and the next as locate, investigate (one debugger per hypothesis family, each with a ledger), refute, prove on the old and repaired revision, and incident record stages, and returns a repair proposal with `pushed: false`; mitigation of a live system, the decision to repair and declaring the symptom resolved stay with root. Without a workflow runtime, follow the steps below.

1. Reproduce with the smallest representative case. If reproduction is unavailable, preserve evidence and label conclusions provisional.
2. Maintain a compact hypothesis ledger: candidate cause, supporting/contradicting evidence, discriminating check, and result.
3. Change one relevant factor at a time where practical. Preserve the failing evidence before changes and isolate mutable test resources under [Git usage](${CLAUDE_PLUGIN_ROOT}/guides/git-worktrees.md#parallel-work-and-worktrees).
4. For timing or concurrency failures, measure frequencies and timing; a single successful rerun does not establish an intermittent fix.
5. Use a bounded checkpoint under [shared execution defaults](${CLAUDE_PLUGIN_ROOT}/AGENTS.md#execution-defaults), or root scheduling (skill `doctrine:dispatch`) when dispatching leaves. Stop when the causal chain is supported, remaining hypotheses cannot change the repair, or access/budget prevents further discrimination. Use [recovery](${CLAUDE_PLUGIN_ROOT}/skills/recovery/stalls.md#stalls-and-recovery) for failed milestones; ordinary hypothesis experiments are not recovery retries.

## Hard bugs

Some defects resist the steps above. For these, add the following discipline.

- Split a hard problem into subproblems, such as "the test compiles", "the failing test is identified", and "the first failure is fixed". Give each its own ledger. Start a subinvestigation only when its answer changes the main repair; otherwise drop it or hand it to a separate agent.
- Before debugging, confirm that the logs or traces you rely on actually fire. If they never fire, fix or replace the instrumentation first, or record that the path is unknown.
- When the failure reproduces for one party but not another, diff the runtime, configuration, and source revision before any code change.
- Keep a hypothesis ledger in the task checkpoint when the work spans sessions, so the next agent starts from the same evidence.
- If a stuck trigger fires, stop and follow [stuck triggers](../recovery/stalls.md#stuck-triggers). Escalate or replan; do not run another variant of the same check.

## Repair and validation

- Return the causal explanation, evidence locators, rejected alternatives, and the smallest repair to the assigned implementer through root. Distinguish a workaround from a root-cause fix.
- Record the defect's outcome as a GitHub issue in the affected repository, not as a roadmap or plan node. The issue text states what was observed (the build or commit, and the steps), what was expected, and boolean acceptance checks, with the `bug` label. A security defect gets no public issue (see Issue visibility); its private record uses the `security` label. Root files the issue under skill `doctrine:git-publication`; a leaf proposes the issue text in its result, and the debug-failure workflow returns it as `issue` (title, body, labels). The fix PR links the issue with `Fixes #N`.
- Issue visibility: an issue in a public repository is world-readable and indexed, so check the issue text before filing for local paths, usernames, machine specifics, private project names, session ids, tokens or keys, and content from private repositories or session transcripts, and redact or generalise it. A leaf's proposed issue text is already redacted, so root re-checks it before filing rather than assuming it is clean. A security defect is normally fixed inside its PR's review round with no public issue; one found after merge is recorded privately and fixed in a PR whose public text holds no exploit detail.
- Where feasible, demonstrate the failure on the old revision and success on the repaired revision with the same regression check, and validate adjacent failure paths under [shared validation](${CLAUDE_PLUGIN_ROOT}/guides/validation.md#shared-validation-rules).
- For incidents, verify recovery against the affected service behavior over the relevant observation window, including any residual mitigation. Report symptom resolution separately from certainty about the cause.
- Deliver reproduction steps, tested revisions/environment, experiment outcomes, root-cause confidence, repair/mitigation, and remaining uncertainty. Submit genuinely reusable lessons through catalog maintenance.

## Incident record

For an active incident, mitigation comes first, under user authority through root (see [Scope and inputs](#scope-and-inputs)); the record is written alongside and completed after recovery.

- Timeline: detection, each decision and action with its time and actor, mitigation, recovery and the end of the observation window, with evidence locators.
- Impact: affected users, services, data and duration, measured where possible and marked estimated otherwise.
- Causal chain: trigger, root cause and the contributing factors that let it reach users, each marked confirmed or hypothesis.
- Action items: each with an owner, a due point and a verification check; reusable lessons from them go to root as lesson candidates.

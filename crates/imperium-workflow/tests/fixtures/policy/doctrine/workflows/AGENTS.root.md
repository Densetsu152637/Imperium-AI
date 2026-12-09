# Agent Instructions: Root

Role: root. Load when: you are the top-level root agent, at intake.

## Root responsibilities

This file owns overall task responsibility and reporting. Load owners by trigger from the [owner index](#owner-index), only the linked section. Leaves use the [leaf index](AGENTS.leaf.md#leaf-index).

## Owner index

| Trigger | Load | Also load |
| ------- | ---- | --------- |
| Intake of implementation work: check the project's plans location for a plan | skill `doctrine:implementation-planning` (Pickup) if one is found | Plan document |
| Delegating, assigning, redirecting or accepting subagent work | Every section of [root dispatch](root-dispatch.md) | |
| Choosing a research assignment's model or effort | skill `doctrine:research` (dispatch) | [model and effort selection](root-dispatch.md#model-and-effort-selection) |
| Setting or re-checking the agent pool cap | [agent pool](root-dispatch.md#agent-pool) | |
| Stalls, limits, replacement or ownership transfer | skill `doctrine:recovery` (Stalls and recovery) | |
| Writing the first checkpoint, before handoff or expected context loss | skill `doctrine:recovery` (Context recovery) | |
| Pushes, PRs and merges | skill `doctrine:git-publication` | |
| Triaging lesson candidates | [failure catalog index](../learning/failure-catalog.md#index) | |

Shared owners: every entry in the [leaf index](AGENTS.leaf.md#leaf-index), applied in full by root, including sections marked root only.

# Agent Instructions: Leaf

Role: leaf. Load when: you are a dispatched agent; this is the entrance for every dispatched agent.

## Execution authority

- A leaf executes one narrow or wide goal for root, the only coordinator.

## Leaf index

Open an owner only when the brief names it or your own work triggers it, and read only the linked section. Skip any section marked root only.

| Trigger | Load | Skip unless |
| ------- | ---- | ----------- |
| External evidence; comparing external options | skill `doctrine:research` | |
| Incorrect behavior or incidents | skill `doctrine:debugging` | |
| Threats and vulnerabilities | skill `doctrine:security-assessment`, from Scope and threat model | The ceiling section is root only |
| Changing code | [coding standards: apply these rules](../guides/coding-standards.md#apply-these-rules) | |
| Writing tests or finishing code work | [validation and completion](../guides/coding-standards.md#validation-and-completion) | |
| Running checks or reporting results | [shared validation rules](../guides/validation.md#shared-validation-rules) | |
| Builds, tests or lints the project's CI covers | skill `doctrine:ci-and-hardware` (CI-first checks; Parallel CI with parallel workers) | |
| Extensive hardware tests | skill `doctrine:ci-and-hardware` (Shared hardware tests) | Shared hardware is involved |
| Pushing | Never: leaves do not push; report the commit SHA to root, which publishes (`doctrine:git-publication`) | |
| Stalls, missing inputs or limits | skill `doctrine:recovery` (Stalls and recovery) | |

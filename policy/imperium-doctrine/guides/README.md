# Shared guidance

Role: shared. Lane: core. Load when: a human wants the guide overview; agents use the owner indexes instead.

This folder holds the shared guides that stay files, validation, host adapters and peer messaging, plus stubs at the old paths of guides that moved into skills: coding standards, conventions and pattern guides (`doctrine:coding`), Git usage (`doctrine:git-usage`), environment configuration (`doctrine:environment-configuration`), build output (`doctrine:ci-and-hardware`), containers, worktrees, publication, GitHub Actions, coordination, recovery and usage accounting. Which guide section applies to which trigger lives only in the two indexes:

- Root: owner index.
- Leaf: [leaf index](../workflows/AGENTS.leaf.md#leaf-index).

Human-facing summary; agents load applicable sections under [shared discovery](../AGENTS.md#context-and-discovery). Resolve placeholders and commands against the consuming project's files.

Maintaining the workflow: companion rules live in [AGENTS.md](../AGENTS.md#scope-and-policy-ownership). The always-loaded files (AGENTS.md, CLAUDE.md, the two role entrances) stay lean: triggers and always-applicable rules only, with rationale in the owning skill.

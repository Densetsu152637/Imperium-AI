---
name: operations
description: "Use when upgrading dependencies, migrating code at scale, releasing, applying infrastructure as code, tuning performance or running long loops."
---

# Operations

Role: shared. Lane: core. Load when: the task upgrades dependencies, migrates code at scale, releases, applies infrastructure, tunes performance or runs a long loop.

Load only the file that matches the work; a task spanning two loads both.

- [Dependency upgrades](dependency-upgrades.md): version bumps of libraries, toolchains or base images, and their lockfiles.
- [Migrations](migrations.md): codemods and mechanical changes across many files or packages, executed in batches.
- [Release](release.md): versioning, tagging and publishing packages or artifacts.
- [Infrastructure](infrastructure.md): infrastructure as code and cluster manifests (Terraform, Pulumi, Kubernetes and the like).
- [Performance](performance.md): speed, memory or throughput work judged by measurement.
- [Loops](loops.md): repeated fix-and-check or polling runs with many iterations.

## Shared rules

- Irreversible steps (publish, tag push, infrastructure apply or destroy, data migration, deletion) need user authority through root; a 0.x.y release under [release autonomy](release.md#release-autonomy) carries it. A leaf prepares the step and its evidence and reports it; root asks the user. The [git guard](${CLAUDE_PLUGIN_ROOT}/hooks/README.md#rules) denies publish and infrastructure commands to leaves and does not prompt root, so root checks the authorization itself.
- Record evidence per step: command, revision, output locator and verdict, under [shared validation](${CLAUDE_PLUGIN_ROOT}/guides/validation.md#shared-validation-rules).
- Set a rollback point before each step that changes shared state (a commit, tag, state backup or saved plan) and state how to return to it.
- Heavy runs (full suites, benchmarks, large builds) follow [shared hardware tests](${CLAUDE_PLUGIN_ROOT}/skills/ci-and-hardware/SKILL.md#shared-hardware-tests).

---
name: coding
description: "Use when writing or changing code: change-size rule, docs alignment, tests, language defaults, pattern guides."
---

# Coding standards

Role: shared. Lane: core. Load when: changing code or code-adjacent artifacts.

## Apply these rules

- Follow project/framework conventions and existing helpers. Make the smallest cohesive change meeting requirements; no speculative abstractions or unrelated rewrites.
- Refactors must adapt the affected system wherever the new design requires it, including consumers, interfaces, integrations, tests, and documentation. Remove superseded pieces; do not add compatibility shims or parallel paths solely to preserve the old design. Keep this bounded to the affected system and follow explicit user instructions about preservation, compatibility, or scope.
- Validate untrusted input at boundaries; preserve failures, cancellation, and resource cleanup. Never report failure as success.
- Load [coding conventions](${CLAUDE_PLUGIN_ROOT}/skills/coding/conventions.md) when writing new functions, components, modules or substantial new logic in a language, introducing a language/framework without established conventions, designing/reviewing API or state contracts, or changing error/cancellation/resource handling; only small edits inside an existing function need it. New code follows the language's default paradigm even inside a file written in another style; do not rewrite working code to the default unless the task touches it materially. Splitting a touched file over the size review trigger is not restyling; the [maintainability guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/maintainability.md#change-hygiene) requires it.
- Load the [pattern guides](${CLAUDE_PLUGIN_ROOT}/skills/coding/patterns/README.md) when designing, implementing, or reviewing the structure of non-trivial code: [function and class structure](${CLAUDE_PLUGIN_ROOT}/skills/coding/patterns/structure.md) plus the paradigm guide that fits the code, using only the relevant language sections. Code that starts child processes also loads [process ownership](patterns/rust-processes.md). Rust code that touches the file system also loads the [Rust file system guide](patterns/rust-filesystem.md). Load the paradigm guide whenever you write new functions, modules or substantial new logic; only small edits inside an existing function need none. Project conventions take precedence, but a surrounding file's style is not a project convention.
- Load the [language guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/README.md) for each language when writing new functions, modules or substantial logic, or reviewing such code; small edits inside an existing function need none. Every non-trivial code review also checks for missed optimisations with [performance review findings](${CLAUDE_PLUGIN_ROOT}/skills/coding/performance.md#review-findings) and the relevant [workload section](${CLAUDE_PLUGIN_ROOT}/skills/coding/performance.md#workloads); load the whole [performance guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/performance.md) when changing a hot path or a performance-sensitive workload.
- Load the [maintainability guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/maintainability.md) (file, function and complexity limits, how to split, change hygiene, review) and the [design and readability guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/design.md) (decoupling, dispatch, readability, documentation) when creating files or modules, adding substantial code, or reviewing code. A change that touches a file over its size review trigger splits that file under the trigger in the same pull request; put a new responsibility in a new module.
- Load [UI design](ui-design.md) when designing, building or reviewing a user interface (app, website, component or theme); a UI change also updates its [user journeys](../user-journeys/SKILL.md).
- Load [writing](${CLAUDE_PLUGIN_ROOT}/skills/coding/writing.md) when the deliverable is documentation, a specification or a report, and [onboarding](${CLAUDE_PLUGIN_ROOT}/skills/coding/onboarding.md) for first work in an unfamiliar repository.

## Documentation alignment

- Documentation is part of the deliverable, not optional polish. Reflect every repository implementation/refactor in relevant project documents in the same task: identify affected docs during scoping, assign ownership with implementation, and update behavior, interfaces, configuration, architecture, and usage. An implementation/refactor without a doc update is incomplete unless the result states an explicit "no documentation impact" reason (for example, a purely internal change with no behavior, interface, configuration, architecture, or usage effect). Prose-only or trivial edits need no new docs.
- Default home is the project's `docs/` folder unless the project already has an established documentation location or convention, which wins. For a non-trivial implementation/refactor in a project with no docs, create a focused `docs/` page rather than skipping; README and inline comments complement but do not replace it.
- Write or update docs from the final code as a verification pass: any mismatch, gap, unhandled case, or unclear behavior surfaced while writing is an implementation defect to fix or report, not something to paper over in prose.
- Commit doc changes with the implementation they describe (same commit or same task series) so doc-bearing commits are routine.
- Compare affected documents with the final implementation during acceptance and report unresolved gaps. For research implementations with a maintained research paper, also load the scoped paper-update rules in skill `doctrine:research`; ordinary software work needs no paper artifacts.

## Validation and completion

- Add/update behavior-focused tests for material behavioral changes and regressions, covering relevant edge/failure paths. No tests that mirror implementation, and no runtime tests for prose-only or reversible low-impact edits without behavioral risk.
- Rely on PR CI for required project format/lint, type/build and focused checks: do not run them locally for routine validation ([CI-first checks](../ci-and-hardware/SKILL.md#ci-first-checks)). Cite the PR run as validation. Run locally only for the five exceptions there: a CI failure its log cannot explain, a recorded hosted-CI outage, a private repository, a check that needs hardware the hosted runners lack, or local PR checks that a project or the owner has switched on.
- Measure before claiming performance gains.

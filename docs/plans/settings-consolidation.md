# Plan: settings consolidation

Revision: 2026-12-12 (revision 1)

Goals:
- G1: a worktree location has one global home (Settings → Worktrees, `worktrees.*`). `sessions.worktree_dir` no longer appears in any settings UI, is migrated once into `worktrees.location = custom` / `worktrees.custom_path`, and is still read as a fallback for configs not yet migrated (test: a config with only `sessions.worktree_dir` set resolves to the same folder before and after migration; a config with `worktrees.location` other than `in-repo` and a stale `sessions.worktree_dir` no longer silently ignores it: migration leaves `worktrees.*` as set and clears the stale key with a log line).
- G2: the environment's worktree folder is shown as an explicit override: labelled as such, placeholder showing the inherited effective location, hint pointing at Settings → Worktrees (not Sessions); a remote runtime shows a notice instead of silently dropping a typed folder (UI test).
- G3: every consumer of the worktree location calls one effective-location function (`imperium runtime ncm use` included; `rg "sessions.worktree_dir" crates apps --type rust --type ts` shows only the registry entry, the migration and tests).
- G4: no settings key is editable from two settings panes: MCP and extensions appear only under Connectors; Daemon and Network are one Daemon section that also holds the auto-start option (UI test over the section map).
- G5: every registry key reaches a sidebar section: `limits`, knowledge, harness, attachments, terminal, voice and context keys get sections or are folded into Agents, Sessions or Media and Voice as the layout below says; `routing.knowledge_model` shows under Knowledge (test: no registry key maps to no section).
- G6: the three worktree on/off controls (`worktrees.mode`, the new-session "Start in a worktree" switch, the environment's `project_worktrees`) have labels and hints that say what each does and do not share a name; the two download-folder labels match.
- G7: docs (`docs/14-projects-and-automation.md` worktrees section, the settings docs) match the code; CI green on the PR.

Scope / non-goals: UI placement, labels, the worktree-location migration and its one resolver. Not in scope: renaming registry keys or unit suffixes (a breaking config change; listed as a later item), making auto-fix worktrees configurable (documented in the Worktrees section hint instead), the environment permissions pane versus the environment config file (both kept; labelled user-private versus repo-shared).

Assumptions: base `origin/experimental` at `734611c4`; settings UI sections come from `apps/desktop/src/settings/sections.ts` (`CONFIG_SECTIONS`) and registry keys in `crates/imperium-config/src/registry.rs`; the audit inventory (root's scratch, summarised below) is accurate for that base.

Relevant paths: `crates/imperium-config/src/{registry.rs,settings.rs}`, `crates/imperium-core/src/{worktrees.rs,state/sessions.rs,autofix.rs}`, `crates/imperium-cli/src/ncm.rs`, `apps/desktop/src/settings/{sections.ts,SettingsWindow.tsx,fields.ts}`, `apps/desktop/src/panels/{EnvironmentRuntimeFields.tsx,NewSessionPanel.tsx}`, `apps/desktop/src/environments/{EnvironmentWindow.tsx,environmentSections.ts}`, `docs/14-projects-and-automation.md`.

## Node table

| ID | Status | Depends on | Owner | Paths |
| -- | ------ | ---------- | ----- | ----- |
| S1 | pending | none | implementer | `crates/imperium-config/src/{registry.rs,settings.rs}`, `crates/imperium-core/src/{worktrees.rs,state/sessions.rs}`, `crates/imperium-cli/src/ncm.rs`, their tests |
| S2 | pending | S1 | implementer | `apps/desktop/src/panels/{EnvironmentRuntimeFields.tsx,NewSessionPanel.tsx}`, `apps/desktop/src/environments/**`, their tests |
| S3 | pending | S1 | implementer | `apps/desktop/src/settings/**`, `crates/imperium-config/src/registry.rs` (labels and section hints only), their tests |
| S4 | pending | S2, S3 | implementer | `docs/**` |

S2 and S3 run in sequence under one implementer (one implementer per feature); the edge set allows either order.

## Dependency graph

```mermaid
graph TD
  S1 --> S2
  S1 --> S3
  S2 --> S4
  S3 --> S4
```

Ready set: S1. Critical path: S1, S2 or S3, S4.

## Node S1: one worktree-location resolver and the migration

- Objective: a single `effective_worktree_location(config, environment)` (or the existing `worktrees.rs` function, extended) that every caller uses: session worktrees, writer-subagent worktrees, `imperium runtime ncm use`. Precedence: environment override, then `worktrees.*`, then the migrated `sessions.worktree_dir` fallback, then `<repo>/.worktrees/<branch>`. A one-time migration on config load: when `sessions.worktree_dir` is set and `worktrees.location` is the default `in-repo`, write `worktrees.location = custom` and `worktrees.custom_path = <dir>/{repo}/{branch}`, then clear `sessions.worktree_dir`; when `worktrees.location` is already non-default, clear the stale key and log that it was superseded. Mark `sessions.worktree_dir` hidden in the registry (no UI) with a deprecation description.
- Acceptance checks: G1, G3; unit tests for each precedence branch and both migration cases; `cargo test -p imperium-config -p imperium-core` covered by CI.
- Outcome:
- Handoff notes: user-only settings stay user-only (`userOnlySettings.ts`); the migration must not write project config.

## Node S2: environment window and new-session labels

- Objective: the environment's folder becomes "Worktree folder override" with the effective inherited location as placeholder (from S1's resolver, through whatever protocol field already carries environment info, or a small addition) and a hint naming Settings → Worktrees; remote runtime shows a notice instead of dropping a typed value on create. Rename "Project worktrees" to a label that says it lets sessions use the repositories' existing worktrees; make the new-session switch's hint say it creates a new worktree for this session.
- Acceptance checks: G2, G6 (environment and new-session parts); component tests.
- Outcome:
- Handoff notes: if the inherited location needs a protocol change, bump the protocol minor version per the repository's convention and note it.

## Node S3: settings sections

- Objective: rework `CONFIG_SECTIONS` and the settings sidebar to this layout: General (appearance, chat), Notifications, Keyboard, Daemon (merged with Network, plus auto-start), Sessions (archive, resume, checkpoints, attachments, terminal), Worktrees, Agents (steps, harness, context, limits), Knowledge (including `routing.knowledge_model`), Models (models, routing, runtimes, hardware), Memory, Connectors (MCP, extensions, plugins; remove their separate sections), Permissions and Budgets, GitHub, Media and Voice, Pets, API, Data. Align the two download-folder labels. Add a test that every registry key maps to exactly one section.
- Acceptance checks: G4, G5, G6 (download labels); settings tests.
- Outcome:
- Handoff notes: keys are not renamed; only their section and labels change. Settings search must still find every key.

## Node S4: documentation

- Objective: update `docs/14-projects-and-automation.md` (worktrees: one global home, the override, precedence, migration, auto-fix's fixed location) and any settings docs to match S1 to S3.
- Acceptance checks: G7; the repository's docs checks pass in CI.
- Outcome:
- Handoff notes:

## Later items (not planned)

- Rename model keys to `*.model` and unify unit suffixes, with a config migration.
- Per-environment toggles for `mcp.trusted_projects`, `github.session_gh` and `memory.write.environment` (today global lists of environment facts).
- Configurable auto-fix worktree location.

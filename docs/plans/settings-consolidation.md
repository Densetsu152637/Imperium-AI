# Plan: settings consolidation

Revision: 2026-12-12 (revision 5: plan gate on revision 4 applied; see Gate decisions, which override earlier text)

Goals:

- G1: a worktree location has one global home (Settings → Worktrees, `worktrees.*`). `sessions.worktree_dir` no longer appears in any settings UI. Nothing is rewritten on load: the existing read-time fallback (`settings.rs` `effective_location`, `layers.rs` normalisation) keeps resolving a config that only sets the legacy key to the same folder as today (test, including the `IMPERIUM_SESSIONS__WORKTREE_DIR` env var, project and daemon layers). When the legacy key is set alongside a non-default `worktrees.location`, a config warning names the superseded key (test), and the key is kept. Settings → Worktrees shows a notice while the legacy key is in effect, with a user-initiated "Move to Worktrees settings" action that rewrites the user layer only, disabled with a reason when the key comes from another layer (UI test).
- G2: the environment's worktree folder is shown as an explicit override: labelled as such, placeholder showing the inherited effective location, hint pointing at Settings → Worktrees (not Sessions); a remote runtime shows a notice instead of silently dropping a typed folder (UI test).
- G3: every consumer of the worktree location calls one resolver: session and writer-subagent worktrees, and `imperium runtime ncm use` (`crates/imperium-cli/src/ncm.rs` `agent_folders`), which gets the resolver's folder set (static prefix of a `custom_path` template, plus environment overrides). `rg -n "sessions.worktree_dir" crates apps` shows only the registry entry, the read-time fallback, protocol docs that now point at `worktrees.*`, and tests.
- G4: no settings key is editable from two settings panes: MCP and extensions appear only under Connectors; Daemon and Network are one Daemon section that also holds the auto-start option (UI test over the section map).
- G5: every registry key reaches a sidebar section: `limits`, knowledge, harness, attachments, terminal, voice and context keys get sections or are folded into Agents, Sessions or Media and Voice as the layout below says; `routing.knowledge_model` shows under Knowledge (test: no registry key maps to no section).
- G6: the three worktree on/off controls have distinct labels and hints that state their effect: the new-session switch "Start in a new worktree", the environment's `project_worktrees` "Use the repositories' existing worktrees", and `worktrees.mode` a label naming it as the default for new sessions (test asserts the three labels are distinct); the two download-folder labels match.
- G8: a plain absolute folder (for example `D:\Worktrees`, drive letters, backslashes and spaces included) is accepted for `worktrees.custom_path`: it is stored as given and resolved as `<folder>/{repo}/{branch}`, like the existing migrated suffix; setting `worktrees.location = custom` and `worktrees.custom_path` works in either order and in one `config.set` call with both keys (regression tests for the exact error the user hit: `must contain {branch}, {session} or {task}`); the Worktrees pane hint says a plain folder is fine and placeholders are optional.
- G9: each setting has one validator, whichever route writes it: `runtime.set_server` (for `runtime.llamacpp.custom_path`), `api.set` (for `api.openai_compatible.*`) and `workspaces.move` (for `workspaces.root`) call the same per-key validation as `config.set` and keep only their extra side effects (moving files, restarting a server); no method is removed (tests: the same invalid value is refused with the same message through both routes).
- G7: docs (`docs/14-projects-and-automation.md` worktrees section, the settings docs) match the code; CI green on the PR.

Scope / non-goals: UI placement, labels, the worktree-location migration and its one resolver. Not in scope: renaming registry keys or unit suffixes (a breaking config change; listed as a later item), making auto-fix worktrees configurable (documented in the Worktrees section hint instead), the environment permissions pane versus the environment config file (both kept; labelled user-private versus repo-shared).

Assumptions: base `origin/experimental` at `734611c4`; settings UI sections come from `apps/desktop/src/settings/sections.ts` (`CONFIG_SECTIONS`) and registry keys in `crates/imperium-config/src/registry.rs`; the audit inventory (root's scratch, summarised below) is accurate for that base.

Relevant paths: `crates/imperium-config/src/{registry.rs,settings.rs,layers.rs}`, `crates/imperium-protocol/src/methods/{environments.rs,export.rs}`, `crates/imperium-core/src/{worktrees.rs,state/sessions.rs,autofix.rs}`, `crates/imperium-cli/src/ncm.rs`, `apps/desktop/src/settings/{sections.ts,SettingsWindow.tsx,fields.ts}`, `apps/desktop/src/panels/{EnvironmentRuntimeFields.tsx,NewSessionPanel.tsx}`, `apps/desktop/src/environments/{EnvironmentWindow.tsx,environmentSections.ts}`, `docs/14-projects-and-automation.md`.

## Node table

| ID | Status | Depends on | Owner | Paths |
| -- | ------ | ---------- | ----- | ----- |
| S1 | pending | none | implementer | `crates/imperium-config/src/{registry.rs,settings.rs,layers.rs}`, `crates/imperium-core/src/{worktrees.rs,state/sessions.rs,environments.rs}`, `crates/imperium-cli/src/ncm.rs`, `crates/imperium-protocol/**` (move action and layer report, protocol minor bump; method docs), `crates/imperium-core/src/rpc.rs`, their tests |
| S2 | pending | S1 | implementer | `apps/desktop/src/panels/{EnvironmentRuntimeFields.tsx,NewSessionPanel.tsx}`, `apps/desktop/src/environments/**`, `crates/imperium-protocol/**` and its daemon handler if the inherited location needs a field, their tests |
| S3 | pending | S1 | implementer | `apps/desktop/src/settings/**`, `crates/imperium-config/src/registry.rs` (labels only), their tests |
| S5 | pending | S1, S3 | implementer | `crates/imperium-core/src/{onboarding.rs,openai/mod.rs,rpc/config.rs}`, `crates/imperium-config/src/{settings.rs,registry.rs}` (shared validators), their tests |
| S4 | pending | S2, S3, S5 | implementer | `docs/**` |

S2 and S3 run in sequence under one implementer (one implementer per feature); the edge set allows either order.

## Dependency graph

```mermaid
graph TD
  S1 --> S2
  S1 --> S3
  S2 --> S4
  S3 --> S4
  S1 --> S5
  S3 --> S5
  S5 --> S4
```

Ready set: S1. Critical path: S1, S2 or S3, S4.

## Gate decisions (revision 5, binding)

- G8 has no multi-key `config.set` batch. Instead: a "plain folder" is an absolute path with no `{` or `}`; it is accepted and resolved as `<folder>/{repo}/{branch}`. Templates that contain braces still need `{branch}`, `{session}` or `{task}`. `worktrees.location = custom` with an empty `custom_path` is a pending, non-error state that resolves as `in-repo` without a warning, so the two keys can be set in either order (S1, `registry.rs` edit path and `layers.rs` drop-invalid). Tests also cover `agent_folders` and the inside-repository refusal (`worktrees.rs`) with a suffix-resolved folder.
- G9: filesystem checks (file exists, server binary) run only when a value is written, never when layers load; an unrelated key stays editable when the file is missing (test). `api.set` writes all its keys or none (test). The `listen_ip`/`expose` checks now also apply through `config.set` (a security fix; note it in the PR). `workspaces.root` already routes through `workspaces.move`: add a test only.
- S5 edits `crates/imperium-core/src/rpc.rs` dispatch only if needed, after S1 (edge exists).
- One protocol minor bump for this branch, in one node; keep `snapshots/methods.txt` edits in that node.

## Node S1: one worktree-location resolver and the migration

- Objective: one resolver (extend `worktrees.rs` / `settings.rs` `effective_location`) that every caller uses: session worktrees, writer-subagent worktrees, and `ncm.rs` `agent_folders` (which needs the set of folders agents may write to: the static prefix of a `custom_path` template, plus each environment's override). Precedence: environment override (keeps its own `<dir>/<repo>/<branch>` layout and its `valid_worktree_dir` check; it does not take `worktrees.location` templates; document this), then `worktrees.*`, then the existing read-time `sessions.worktree_dir` fallback (only while `worktrees.location` is the default `in-repo`), then `<repo>/.worktrees/<branch>`. No write on load. Give `sessions.worktree_dir` a deprecation description in the registry (S1 does not touch the UI; S3 hides it); emit a config warning, through the existing config-warning path, when it is set alongside a non-default `worktrees.location`; add the user-initiated move action's backend: a protocol method (or a field on the config-entries payload plus a method) in `imperium-protocol`, handled in `crates/imperium-core/src/rpc.rs`, that reports which layer supplies the legacy key and rewrites the user layer only; bump the protocol minor version. Update the protocol method docs that still name the global `sessions.worktree_dir`.
- Also in S1 (G8): accept a placeholder-less absolute `custom_path` (resolve with `/{repo}/{branch}`), validate `worktrees.location` and `worktrees.custom_path` as a pair after a multi-key write so order does not matter, and let `config.set` take several keys atomically if it does not already.
- Acceptance checks: G1, G3, G8; unit tests for each precedence branch, the warning, the move action (user layer, and refused for env-var, project and daemon layers), and `agent_folders` with a templated `custom_path` and an environment override; `cargo test -p imperium-config -p imperium-core -p imperium-cli` covered by CI.
- Outcome:
- Handoff notes: user-only settings stay user-only (`userOnlySettings.ts`); nothing writes project or daemon config; `{trees}/` and trailing-slash normalisation in `layers.rs` must keep working.

## Node S2: environment window and new-session labels

- Objective: the environment's folder becomes "Worktree folder override" with the effective inherited location as placeholder (from S1's resolver, through whatever protocol field already carries environment info, or a small addition) and a hint naming Settings → Worktrees; remote runtime shows a notice instead of dropping a typed value on create. Rename "Project worktrees" to a label that says it lets sessions use the repositories' existing worktrees; make the new-session switch's hint say it creates a new worktree for this session.
- Acceptance checks: G2, G6 (environment and new-session parts); component tests.
- Outcome:
- Handoff notes: if the inherited location needs a protocol change (for example an `effective_worktree_dir` on environment info), add it in `imperium-protocol` with its daemon handler after S1's protocol change (S2 depends on S1) and bump the protocol minor version again.

## Node S3: settings sections

- Objective: today a registry key's section is its first key segment (`registry.rs` `SettingDef::section()`), and `SettingsWindow.tsx` filters entries by `entry.section === id`. Add a UI-side pane map in `sections.ts` (registry section → pane id, many to one) and make the sidebar, the pane filter and search use it, so keys keep their names and sections. Panes: General (appearance, chat), Notifications, Keyboard, Daemon (daemon and network sections, plus the auto-start app setting), Sessions (sessions, resume, checkpoints, attachments, terminal), Worktrees, Agents (agents, steps, harness, context, limits), Knowledge (knowledge, plus `routing.knowledge_model` through a per-key override in the same map), Models (models, routing, runtimes, hardware), Memory, Connectors (mcp, extensions, plugins; their separate panes removed), Permissions and Budgets, GitHub, Media and Voice (media, voice), Pets, API, Data. Align the two download-folder labels in the registry. Hide `sessions.worktree_dir` through the UI's exclusion list (S3 owns it), and build the Worktrees pane's legacy notice and move action on S1's method. Add a TypeScript test over the full registry key list (the entries payload fixture) that every key maps to exactly one pane and that search finds it, and that `sessions.worktree_dir` does not render while `imperium config set` still accepts it.
- Acceptance checks: G4, G5, G6 (download labels); settings tests.
- Outcome:
- Handoff notes: keys and their registry sections are not renamed; only the UI mapping and labels change. Settings search (`SettingsWindow.tsx` search over `CONFIG_SECTIONS[entry.section]`) must resolve through the pane map.

## Node S5: one validator per setting across routes

- Objective: extract per-key validation into `imperium-config` (or reuse the registry's), and make `runtime.set_server`, `api.set` and `workspaces.move` call it before their side effects, so they and `config.set` refuse the same values with the same message. Keep all methods (no protocol removal); note any behaviour difference fixed.
- Acceptance checks: G9; tests through both routes for each of the three settings.
- Outcome:
- Handoff notes: evidence in root's scratch `settings-backend-findings.md` (onboarding.rs:836-893, openai/mod.rs:503-545, config.rs:31-75).

## Node S4: documentation

- Objective: update `docs/14-projects-and-automation.md` (worktrees: one global home, the override, precedence, migration, auto-fix's fixed location) and any settings docs to match S1 to S3.
- Acceptance checks: G7; the repository's docs checks pass in CI.
- Outcome:
- Handoff notes:

## Later items (not planned)

- Rename model keys to `*.model` and unify unit suffixes, with a config migration.
- Per-environment toggles for `mcp.trusted_projects`, `github.session_gh` and `memory.write.environment` (today global lists of environment facts).
- Configurable auto-fix worktree location.

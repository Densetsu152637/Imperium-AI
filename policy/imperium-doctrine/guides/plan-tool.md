# Plan tool

Role: root. Lane: core. Load when: a plan has grown past a handful of nodes, or you update, merge, split or render plan nodes with `plan.mjs`.

`plan.mjs` keeps a plan or roadmap as data, so a long-running session (or several PRs at once) updates a node with one command instead of hand-editing a large Markdown table. It is plain Node with no dependencies and works on any host: Claude Code, Codex, Gemini or a plain shell. The [implementation planning](../skills/implementation-planning/SKILL.md#plans-as-data) skill says when to use it; this guide is the reference.

## Running it

- From any checkout of Doctrine: `node <doctrine>/scripts/plan.mjs <command> --plan <dir> [--json]`, where `<doctrine>` is the checkout, or the installed plugin folder, that holds `scripts/plan.mjs`. Node 24 or later.
- Give the plan folder with `--plan <dir>` or the `DOCTRINE_PLAN_DIR` environment variable. Add `--json` for output an agent can parse; without it the output is for people.
- Exit codes: 0 success, 1 an error or a failed `check`, 2 a usage error. Errors are one-line messages on stderr (a JSON object with `--json`).

### Claude Code (Claude lane)

The plugin root is `${CLAUDE_PLUGIN_ROOT}`, so the tool is `node ${CLAUDE_PLUGIN_ROOT}/scripts/plan.mjs <command> --plan <dir>`. Agents spawned by root get the same path in their brief.

## Data model

A plan folder holds `plan.json` (schema version, title, groups, gates, revision log, moves to issues) and `nodes/<id-slug>.json`, one file per node, so parallel PRs rarely conflict. Both files are written with sorted keys, two-space indent and LF, so diffs stay small and the same plan always serialises the same way. A node holds:

- `id`, `title`, `group`, `kind` (`pr`, `decision`, `input`, `review`, `task`, `unrefined`), `status` (`pending`, `in progress`, `in review`, `blocked`, `done`, `owner-deferred`), `size` (`minor-set`, `few-medium`, `large`, or unset).
- `security` (true or false) with a `securityReason`, and a `blockedReason` while blocked.
- `repos`, `paths`, `depends` (hard dependencies only), `aliases` (retired IDs), `issues` and `prs` (`owner/repo#N`), `notes`.
- `acceptance`: a checklist of `{ text, done, origin }`, where `origin` is the node ID the item came from, kept through merges and splits.

A node ID is 1 to 60 characters. It starts with a letter or digit and can contain letters, digits, `.`, `_`, `/`, `-` and an optional `#number` suffix. Unknown node fields are refused, so a typo is caught by `check`.

## Commands

Every command takes `--plan <dir>`. An edit either changes the plan or changes nothing.

| Command | Does |
| ------- | ---- |
| `revision` | Print the SHA-256 fingerprint of the plan and all nodes as 64 lowercase hexadecimal characters. |
| `init --title <t>` | Start a plan in the folder. |
| `add <ID> --title <t> [--group g --kind k --size s --depends A,B --repo r --path p --accept text --security --reason r --notes n]` | Add a node. `--repo`, `--path` and `--accept` repeat. A new group is created on first use. |
| `set <ID> <field> <value>... [--pr o/r#N --issue o/r#N --accept text --check n --uncheck n --note text]` | Set `title`, `group`, `kind`, `status`, `size`, `security`, `security-reason`, `blocked-reason`, `notes`, `repos` or `paths`; link a PR or issue; add, tick or untick acceptance items (numbered from 1); append a note. `in-progress` and `in progress` both work. |
| `dep add\|rm <ID> <DEP>...` | Add or remove hard dependencies; an add that makes a cycle is refused and the cycle is named. |
| `merge <A> <B>... --as <A>` | Union the nodes into one. The result takes the union of external dependencies, dependents are re-pointed, every acceptance item stays tagged with its origin and the old IDs become aliases. Refused when a member is not `pending`, when a security-flagged node would mix with others, when the kinds differ or when the result would make a cycle. |
| `split <ID> --part <NEW>=<n,n> [--part-title <NEW>=<title>]` | The inverse: the numbered acceptance items move to the new node. The new nodes take the original's dependencies, and its dependents depend on all of them. The original keeps at least one item. |
| `move-to-issue <ID> <owner/repo#N>` | Remove the node, replace its dependents' edge by a note, and record the move with its acceptance kept. Only `pending`, `blocked` or `owner-deferred` nodes move. |
| `gate add <ID> [--title t --group g --node n] \| gate show\|open\|close <ID>` | A named hold on groups or nodes keeps them out of `ready`. Inspect a gate with `show`. Roadmap gates require their input nodes to be done and prerequisite gates to be closed before you can close them. Closing a gate records your confirmation of any remaining checklist conditions. |
| `show <ID>`, `list [--status s --group g --kind k --security]` | Read nodes. |
| `ready` | Pending nodes whose dependencies are all `done` and that no open gate holds. Excludes `unrefined` nodes. Imported roadmaps also apply the scheduling rules below. |
| `oversplit` | Chains of pending, non-security `pr` nodes in one group with overlapping paths, joined by direct dependencies, each with at most 2 acceptance items. Prints the `merge` command for each and changes nothing. A chain whose merge would be refused is left out. |
| `check [--strict]` | Schema, unknown dependencies (an alias or a moved node is named), self edges, cycles (reported as a path), duplicate IDs, alias completeness (every ID a merge retired still resolves), unknown groups and gate targets, and size sanity (warnings: a `pr` node without a size, a large minor set, a done node with unchecked items). Warnings fail only with `--strict`. |
| `render [--out <dir>]` | Write `plan.md` (overview counts, a node table per group, the Mermaid graph, node bodies), `plan.mmd` and `plan.dot` to `<plan>/render` by default. Deterministic: no clock, sorted IDs, marked "generated, do not edit". |
| `import-md <plan.md> [--source-ref <ref> --alias-map <file>]` | Import a [plan template](../skills/implementation-planning/plan-template.md) or an ecosystem roadmap. Creates the plan if the folder has none. Refuses duplicate IDs, unknown statuses and invalid results before writing plan data. |

## Guarding an edit

The lock lasts for one command. Without `--if-revision`, the last writer wins when two edits set the same field. To protect a decision based on a previous read, use the same plan folder throughout these steps.

1. Capture `revision` **before** reading the nodes or gates that inform the decision. With `revision --json`, take the string from the `revision` field.
2. Pass `--if-revision <revision>` with that same value to **every read** that informs the decision. Supported reads are `show`, `gate show`, `list`, `ready`, `oversplit` and `render`.
3. Pass the same flag and value to the edit. This works with `add`, `set`, `dep`, `merge`, `split`, `move-to-issue`, `gate add`, `gate open`, `gate close` and `import-md` into an existing plan.

Each guarded command compares the whole plan under the lock before returning data, rendering files or applying an edit. If the plan changes from A to B and back to A, a check at write time alone would miss a decision based on B. Guarding the read rejects B before you can use it.

On `stale revision` (exit 1), discard the decision, capture a fresh revision and repeat the reads before reconsidering the edit. A guarded import cannot create a plan. Using the flag with `init`, `revision` or `check`, or supplying a malformed or repeated revision, is a usage error (exit 2).

## Safety

- Reads, writes and `render` take the same exclusive `.plan.lock` in the plan folder. Even readers need permission to create the lock. A command waits up to five seconds by default. Set `DOCTRINE_PLAN_LOCK_WAIT_MS` to a finite, non-negative number of milliseconds to change the wait. The lock coordinates commands in one folder only. Separate clones have independent locks.
- The owner releases the lock on completion or normal exit. A waiting command can recover a lock older than 30 seconds when the original process has exited. If a command is killed during recovery, remove an abandoned `.plan.lock.reap` only after confirming no plan command is running.
- Every file is written to a temp file and renamed. A command that changes several files (a merge touches at least three) stages them all first and restores the originals if any step fails, so a failure leaves the plan as it was.
- Windows and POSIX paths both work: a backslash in `--path` is stored as `/`.
- Rendered output is a view. Never edit it; run `render` again after changing the plan. Commit the data (and, if the project wants a readable copy, the render output) with the change that caused it.

## Migrating a plan

Run `import-md` on the Markdown plan, then `check` and fix any graph errors. For the Imperium ecosystem roadmap format, import reads the numbered roadmap revision's node rows, group goals, gates, node bodies and moves to GitHub issues. It checks the declared counts and preserves the original IDs, hard edges, status qualifiers, repository references, aliases and checklist states and origins. Roadmap nodes keep source locations for the original table row and body. `show` also resolves retired aliases and issue moves for imported roadmaps. A repository renamed from `Imperium-AI` to `Imperium-App` is read under the new name, in imported text and in existing node and plan files, so the two spellings are one reference. Files are rewritten only when an edit changes them.

Pass `--source-ref` with a commit-pinned URL to retain links to historical sections and related documents. The generated Markdown resolves relative links against this URL. Pass the matching `--alias-map` to verify the older IDs against their mapped node, gate or issue. The original Markdown remains the reference for historical narrative and scheduling notes. The data files hold the active graph. Rendered Mermaid and DOT show hard node edges, and the generated Markdown gives gate inputs, targets and checklists separately.

On an imported roadmap, `ready` excludes external `input` nodes and consults the original status qualifiers alongside the current stored node statuses. An optional, deferred, candidate or only-when-measured node can be ready when it is the sole unfinished prerequisite of an otherwise eligible unqualified node. This applies through chains of qualified nodes when every other prerequisite along the chain is done. Open gates and current blocked or owner-deferred statuses keep nodes out of the ready set. Root resolves scheduling priorities and path conflicts when assigning ready work.

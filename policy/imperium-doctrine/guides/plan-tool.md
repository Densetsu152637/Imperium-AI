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

A node ID is 1 to 60 characters: letters, digits, `.`, `_`, `/` and `-`. Unknown fields are refused, so a typo is caught by `check`.

## Commands

Every command takes `--plan <dir>`. An edit either changes the plan or changes nothing.

| Command | Does |
| ------- | ---- |
| `init --title <t>` | Start a plan in the folder. |
| `add <ID> --title <t> [--group g --kind k --size s --depends A,B --repo r --path p --accept text --security --reason r --notes n]` | Add a node. `--repo`, `--path` and `--accept` repeat. A new group is created on first use. |
| `set <ID> <field> <value>... [--pr o/r#N --issue o/r#N --accept text --check n --uncheck n --note text]` | Set `title`, `group`, `kind`, `status`, `size`, `security`, `security-reason`, `blocked-reason`, `notes`, `repos` or `paths`; link a PR or issue; add, tick or untick acceptance items (numbered from 1); append a note. `in-progress` and `in progress` both work. |
| `dep add\|rm <ID> <DEP>...` | Add or remove hard dependencies; an add that makes a cycle is refused and the cycle is named. |
| `merge <A> <B>... --as <A>` | Union the nodes into one. The result takes the union of external dependencies, dependents are re-pointed, every acceptance item stays tagged with its origin and the old IDs become aliases. Refused when a member is not `pending`, when a security-flagged node would mix with others, when the kinds differ or when the result would make a cycle. |
| `split <ID> --part <NEW>=<n,n> [--part-title <NEW>=<title>]` | The inverse: the numbered acceptance items move to the new node. The new nodes take the original's dependencies, and its dependents depend on all of them. The original keeps at least one item. |
| `move-to-issue <ID> <owner/repo#N>` | Remove the node, replace its dependents' edge by a note, and record the move with its acceptance kept. Only `pending`, `blocked` or `owner-deferred` nodes move. |
| `gate add <ID> [--title t --group g --node n] \| gate open\|close <ID>` | A named hold on groups or nodes; held nodes are not ready. |
| `show <ID>`, `list [--status s --group g --kind k --security]` | Read nodes. |
| `ready` | Pending nodes (not `unrefined`) whose dependencies are all `done` and that no open gate holds. |
| `oversplit` | Chains of pending, non-security `pr` nodes in one group with overlapping paths, joined by direct dependencies, each with at most 2 acceptance items. Prints the `merge` command for each and changes nothing. A chain whose merge would be refused is left out. |
| `check [--strict]` | Schema, unknown dependencies (an alias or a moved node is named), self edges, cycles (reported as a path), duplicate IDs, alias completeness (every ID a merge retired still resolves), unknown groups and gate targets, and size sanity (warnings: a `pr` node without a size, a large minor set, a done node with unchecked items). Warnings fail only with `--strict`. |
| `render [--out <dir>]` | Write `plan.md` (overview counts, a node table per group, the Mermaid graph, node bodies), `plan.mmd` and `plan.dot` to `<plan>/render` by default. Deterministic: no clock, sorted IDs, marked "generated, do not edit". |
| `import-md <plan.md>` | Read the node table of the [plan template](../skills/implementation-planning/plan-template.md), and its group list and node bodies when present, into the plan; creates the plan if the folder has none. Refuses an ID that exists, an unknown status or an invalid result, and writes nothing then. |

## Safety

- A command that writes holds a lock file (`.plan.lock`) in the plan folder, so two writers never run at once; a second writer waits a few seconds and then fails with a message. The lock is released when the command ends and on normal process exit, and only by the process that took it; after SIGINT or SIGTERM it stays until it is 30 seconds old, then the next writer takes it over (or delete the file if no plan command is running). Reads take no lock.
- Every file is written to a temp file and renamed. A command that changes several files (a merge touches at least three) stages them all first and restores the originals if any step fails, so a failure leaves the plan as it was.
- Windows and POSIX paths both work: a backslash in `--path` is stored as `/`.
- Rendered output is a view. Never edit it; run `render` again after changing the plan. Commit the data (and, if the project wants a readable copy, the render output) with the change that caused it.

## Migrating a plan

Run `import-md` on the Markdown plan, then `check` and fix what it reports (usually IDs in the `Depends on` column that are not nodes). A project's custom roadmap format needs its own converter that builds nodes with the library in `scripts/plan/` (`scripts/plan/ops.mjs`, `scripts/plan/store.mjs`) or by calling the CLI.

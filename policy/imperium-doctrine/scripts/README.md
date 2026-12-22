# Scripts

Plain Node (24 or later), no dependencies. Hook scripts are described in [hooks](../hooks/README.md); the git guard lets a subagent push only its own feature branch and open a draft PR (rules `leaf-push` and `leaf-pr`). The plan tool (`plan.mjs`) is described in [plan/README.md](plan/README.md).

## check-docs

`node scripts/check-docs.mjs` checks links, anchors, role lines, skill frontmatter, size budgets, eval coverage of skills and private data in the failure catalog; CI runs it on every push. `scripts/check-docs/` separates per-file checks from repository rules. `repository.mjs` runs the latter in report order. The CLI retains all exports. Its tests: `node --test tests/check-docs`. Rule 17 holds the swarm trigger lexicon (`orchestrations/triggers.json`) to the Opt-in and Intensity ladder sections of `skills/swarm/SKILL.md`: the comparison and the tier arithmetic live in `scripts/swarm-lexicon.mjs`, and `tests/check-docs/swarm-lexicon.mjs` covers the schema, each rung and the failure paths. They include a row-keyed snapshot of the always-loaded files' routes (`tests/startup-routes.json`: each index row's trigger and Load targets, each prose bullet's links), so dropping, retargeting or rewording a trigger fails; after a deliberate change, regenerate it with `UPDATE_ROUTES=1 node --test tests/check-docs/routes.mjs` and record reworded triggers in `tests/startup-routes-mapping.md`.

### Lanes (rules 14 and 15)

Doctrine text is split into lanes: `core` (host-neutral), `claude` (the Claude Code adapter and its mechanics) and `imperium` (the Imperium adapter). The tag goes on the Role line, after the role word: `Role: leaf. Lane: core. Load when: ...`. It is optional for now. Tooling reads the role word first, so a tagged line gates exactly as an untagged one. A file without a tag takes the lane of its path (`CONFIG.lanes.pathDefaults`: the content directories are core, `CLAUDE.md`, `commands/`, `hooks/`, `scripts/` and `.claude-plugin/` are claude); files on no listed path are not lane-checked. A section whose heading ends in `(Claude lane)` or `(Imperium lane)` is host-lane text to the next heading of the same or higher level. These are rules 11 and 12 of the lanes design; the checker already used those numbers.

- Rule 14, lane purity: core text must not name a host token (`CONFIG.lanes.hostTokens`: `subagent_type`, `SendMessage`, `mcp__` and the like), link a host-lane file or link a host-lane section, except inside a host-lane section; `CLAUDE.md` and `IMPERIUM.md` are the only host files core may link. Existing violations are counted per file and token in `tests/lanes-baseline.json`, a ratchet that may only shrink: a count above its entry fails, and so does an entry above its count. After removing violations, run `node scripts/check-docs.mjs --write-lanes-baseline`, which refuses to raise any entry. The pack-root placeholder `${CLAUDE_PLUGIN_ROOT}` remains allowed until relative links are verified on both hosts. The current ratchet has zero entries. A plugin checkout must carry the file; elsewhere the rule is off without it.
- Rule 15, floor markers: each `<!-- floor: <owner path>#<anchor> <sha8> -->` line of `IMPERIUM.md` must hold the first 8 hex digits of the SHA-256 of the normalised owner section. Inactive until `CONFIG.lanes.floorMarkersActive` is set, with the Lane B entry.

Tests: `tests/check-docs/lanes.mjs` and, for the role word under a tag, `tests/hooks/skill-guard.test.mjs`.

## workflow-trace

`node scripts/workflow-trace.mjs` checks the built-in workflows against their [orchestrations](../orchestrations/README.md): it runs each library script in Node with host shims (`agent`, `parallel`, `pipeline`, `phase`, `log`, `workflow`, `args`, `budget`) against its fixture for every tier its contract lists, then compares the recorded trace with `trace.golden.json` and checks the contract's invariants. Exit 1 on any problem. `node scripts/workflow-trace.mjs --write <name>` regenerates one golden. The modules are under `scripts/orchestrations/` (`schema.mjs` for the schema subset, `contracts.mjs` for the checks, `trace.mjs` for the shims). Tests: `node --test tests/orchestrations`. CI runs both in the Docs workflow.

## merge-train

`node scripts/merge-train.mjs --repo <owner/name> --base <branch> --checkout <clean worktree> --prs 12,15,18 [--dry-run] [--timeout-min 90]` merges ready PRs through a throwaway train branch, for repositories without GitHub's merge queue (personal accounts). Policy for when to use it: [git publication](../skills/git-publication/SKILL.md#merge-train); CI requirements: [CI speed](../skills/github-actions/ci-speed.md). It needs `git` and an authenticated `gh`. The repository must not enable strict "require branches to be up to date before merging" protection, which would reject every train merge after the first; the script's own base check replaces it. Use `--require "CI gate"` (repeatable) on repositories with an aggregate gate job, so the train is green only when that check is present and successful (on Imperium-App: `--require "CI gate"`).

1. Drops PRs that are not open, are drafts, target another base or fail provenance: by default only same-repository PRs by the repository owner or an `--allow-author` login are admitted, and `--allow-forks` opts out. The filter checks the PR author and head repository, not who pushed later commits to the branch; hosted-only trains mitigate this. With `--allow-forks` the summary sets `outsideCode`; run such trains on hosted runners only. Records the base SHA the train is cut from. Cuts `train/<timestamp>` from `origin/<base>` and merges each PR head with `--no-ff` in the given order; a PR that conflicts is dropped and reported.
2. Pushes the train branch, then polls the check runs and workflow runs of its head (backoff 20 s up to 120 s) until all are complete and green on two polls. Green needs at least one success and no failure. Only a `failure` is red; `cancelled`, `action_required`, `stale`, `timed_out`, a missing `--require`d check, no check runs within `--grace-sec` or `--timeout-min` stop the run as an infrastructure problem, with no bisection and no culprit.
3. On green, checks that the remote base still equals the SHA the train was cut from, then runs `gh pr merge --squash --match-head-commit <tested head>` for each PR in order, never updating their branches. After each merge the merge commit's first parent must equal the base the merge was expected on (a foreign commit that landed just before ours is caught here) and the base must equal that merge commit before the next; otherwise it stops with "base moved" and lists the remaining PRs in `notRun`. A transient "Base branch was modified" 405 is retried up to 3 times (5, 10, 15 s), rechecking the base before each retry. It stops at the first failed merge.
4. On red, splits the PR list in halves and runs each half on a new train (the second half after the first half merged), down to single PRs, and reports the culprits. A timeout or missing checks stops the run and merges nothing from that train.
5. Deletes the train branches this run made, locally and on the remote, including on SIGINT and SIGTERM.

It prints a JSON summary (`merged`, `dropped`, `culprits`, `notRun` for every PR neither merged, dropped nor a culprit, `stopped`, `error`, `outsideCode`, `trains`, `wouldMerge` for a dry run) on stdout and progress on stderr; exit 0 means nothing failed, 1 a culprit, a stopped run or any error after preflight (the summary is still printed), 2 a usage or preflight error. Hardening: it never pushes to the base, never force-pushes, never uses `--admin`, pushes and deletes only `train/*`, and refuses a dirty checkout. `--dry-run` builds the train locally to find conflicts and changes nothing remote. Its code is split under `scripts/merge-train/` (args, classify, merger, io, train phases); `scripts/merge-train.mjs` is the entry point and keeps the exported names. Its tests: `node --test tests/merge-train`.

Doctrine's own CI (`.github/workflows/docs.yml`) is ready for the train: it runs on pull requests, pushes to `main` and `train/**` (no path filter, hosted runners only); a new push or a retarget cancels a pull request's superseded run; a title or body edit, or a reopen, queues behind it. A pull request into `release/**` runs only docs and `xhost` on Ubuntu, any other run every job on all three systems (`.github/ci-scope.mjs`), and the final `gate` job fails unless every job due succeeded. It has no affected-only split, cache or local-runner routing; self-hosted runners would be a prerequisite for the routing in `skills/github-actions/ci-speed.md`.

## usage-report

`node scripts/usage-report.mjs <session.jsonl> [--before <ISO>] [--subagents <dir>] [--json] [--agents]` reports token use for one Claude Code root session and the `subagents/agent-*.jsonl` transcripts beside it. It runs locally and only prints; no data leaves the machine.

- Usage is deduplicated by `message.id`; the last streamed record of a message carries its final usage.
- Weighted units: input + 0.1 × cache read + 1.25 × cache write + 5 × output (list-price ratios).
- `--before <ISO>` (with `Z` or an explicit offset; an offset-less time is refused because it would read as local time) applies a frozen cutoff: root main-chain records at or after it are ignored, and a subagent transcript counts, whole, only if its first record is before it. A subagent still running at the cutoff therefore counts its later records too, so a snapshot taken later can report slightly more than a measurement taken nearer the cutoff.
- Per agent: turns, first-turn and final context, cache read and write, output, units, model, profile and task ID (from `Profile:` and `Task ID:` in the brief), `Skill` calls, tool calls naming the leaf entrance or a profile, and the `SubagentHandback` message length.
- First-turn attachment sizes use `attachment.content` (for `deferred_tools_delta`, the newline-joined `addedNames`; for `instructions`, the sum of `files[].content`), not the record's JSON length.
- Rollups: per profile, model, task ID, and gate. Task IDs `<node>/gate-<plan|impl>-r<N>` roll up to `<node>/gate-<plan|impl>`, and `<node>/fix-r<N>` to `<node>/fix`.
- Root: compactions, context median and maximum, and tool-result characters per tool.
- Transcripts are the host's format and may change; unparsable or non-object lines, non-numeric usage fields, content records without a string timestamp when a cutoff applies (they are skipped), and assistant records without usage or id are counted under "Unknown shapes" instead of failing.

Its tests run over a synthetic two-agent fixture: `node --test tests/usage-report`.

## inbox

`node scripts/inbox.mjs (--session <id> | --dir <path>) [--open] [--since] [--peek] [--json]` is root's rollup of the session's report inbox (`${CLAUDE_PLUGIN_DATA}/inbox/<session_id>/`): one line per leaf task (newest round) with status, pass counts and next owner, indented `open:` lines for false or null verdicts, blocked tasks and invalid files, and `*` on files changed since the last look (`--since` shows only those; `--peek` keeps the mark). The SessionStart hook prints the exact command with the session id. `--findings <task-id> [--pointer <line>]` lists one task's findings from its newest round (the result block's findings array, else its false or null verdicts as `V<n>`; a file with no block lists its `F<n>`, `D<n>` or `R<n>` headings) and checks the leaf's pointer line against that file; it exits 1 on a mismatch. `--details` also prints the block's optional `details` file (opened only with that flag). It accepts nothing. Details: [hooks/report-inbox.md](../hooks/report-inbox.md). Its tests: `node --test tests/hooks` (`inbox-script.test.mjs`, `inbox-findings.test.mjs`).

## ledger

`node scripts/ledger.mjs add|set|note|close|board|next|prune` is the persistent work ledger: tasks (id, repo, kind, title, state, locators, next action and owner, blockers) shared by every session on the machine, in `${CLAUDE_PLUGIN_DATA}/ledger/`. `events.jsonl` is an append-only log (create, update, note, close; appends take a lock directory, so concurrent sessions are safe) and `board.json` the folded cache. `add <id> repo=r title=t [kind= state= owner= next= branch= worktree= pr= agents=a;b reports= blockers=x;y]`, `set <id> key=value...`, `note <id> text`, `close <id> merged|dropped [text]`. `board [--repo r] [--state s] [--mine] [--all] [--json]` prints at most 40 rows; `next` ranks root-owned, unblocked items (ci, in-review, queued, running); `prune` moves items closed more than 14 days ago to `archive.jsonl`. The session id comes from `--session` or `CLAUDE_SESSION_ID`. Errors are messages with exit 1 (usage: 2); values that look like secrets are refused. Library: `scripts/ledger/`. Its tests: `node --test tests/ledger`. The SessionStart `ledger` part injects a summary of at most 1,500 characters. Not yet done: a SubagentStop hook that notes a result pointer against its task ID.

## pursue

`node scripts/pursue.mjs goal init|check|status|close ...` and `sig add|match|expire|list ...` manage pursued goals (a goal file whose checks must all pass) and the CI failure-signature register; library modules are under `scripts/pursue/` (`goal.mjs`, `run.mjs`, `signatures.mjs`, `classify.mjs`, `ci-filter.mjs`, one CLI module per command group). The `pursue-ci.mjs` hook applies the register to command output. Details: [hooks/pursue.md](../hooks/pursue.md). Its tests: `node tests/pursue/index.js [<case>...]`.

## retire

`node scripts/retire.mjs --path <worktree> [--path ...] [--merged-head <sha> ...]` retires worktrees now; `node scripts/retire.mjs --sweep --checkout <any checkout>` is the backstop sweep over every worktree. Options: `--integration <ref>` (default `<remote>/HEAD`, else `<remote>/main`), `--remote <name>`, `--no-fetch`, `--no-gh`, `--dry-run`. It runs `git fetch --prune` first (a failed fetch means pushed-ness is not used as proof), runs git from the primary checkout, and refuses the primary checkout, locked worktrees, a worktree holding the caller's current directory, and any worktree whose `git status --porcelain --untracked-files=all --ignored` lists anything but build output (`scripts/retire/inspect.mjs` `BUILD_DIRS`). Proof that the head is safe, in order: a `--merged-head`, ancestry of the integration ref, a remote-tracking ref containing it, or `gh pr list --state merged --head <branch>` reporting it. It then runs `git worktree remove` (never `--force`) and `git branch -d`, or `-D` when the proof is a merged PR head or a push. It prints JSON (`records` with status `retired`, `would retire`, `retained` or `excluded`, the reason or proof, the build output and bytes, and `bytesFreed`); exit 0, 1 when a named worktree was retained, 2 on usage or git errors. A redirected build directory is not removed by the script; that stays with step 7 of safe cleanup. `node scripts/merge-train.mjs ... --retire` runs the same step after its merges, on the worktrees whose head is a merged PR's head, and adds `retired` to its summary. Its tests: `node --test tests/retire`.

## changelog-assemble

Node fragments: see [changelog-assemble](changelog-assemble/README.md).

## publish-check

Read-only check root runs before a push and before `gh pr create` or `gh pr ready`: see [publish-check](publish-check/README.md).

## fresh-base

Root's worktree admission step and the leaf preflight check: see [fresh-base](fresh-base/README.md).

## week-survey

Read-only end-of-week survey of branches, worktrees and storage: see [week-survey](week-survey/README.md).

## agent-models

`node scripts/agent-models.mjs --check` checks that each `agents/*.md` `model:` line matches its canonical `tier:` (economy or specialist, never frontier) through the Claude tier map in [host adapters](../hosts/claude-code.md#model-and-effort); `--write` regenerates the `model:` lines. CI runs the check through `node --test tests/check-docs`.

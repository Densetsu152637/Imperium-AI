# Imperium Doctrine hooks

The plugin's hooks are in `hooks.json`; the scripts are plain Node (no dependencies) under `scripts/hooks/`, run in exec form as `node ${CLAUDE_PLUGIN_ROOT}/scripts/hooks/<name>.mjs`.

**These guards are best-effort.** The Bash and PowerShell guard matches command text; it cannot see aliases, scripts that run `git` internally, `cd` before a command, environment tricks, or commands built at run time. It lowers the chance of a mistake and gives a clear, prefixed reason when a rule is hit. It is not a security boundary. Every script except the git guard ([it fails closed](git-guard-limits.md)) fails open: on any error, unreadable input or unknown scope it exits 0 with no output, so a hook bug never blocks work.

A subagent is recognised by a non-empty `agent_id` in the hook input. The main session (root) has none, so leaf-only rules never apply to it.

## Rules

Deny reasons start with `DOCTRINE-DENY:<rule>:`. Ask-level rules deny leaves and never prompt root.

| Hook | Event and matcher | Rule | Applies to |
| ---- | ----------------- | ---- | ---------- |
| `git-guard.mjs` | PreToolUse `Bash\|PowerShell` | `force-push`: `push -f`, `--force`, `--force-with-lease[=..]`, `--force-if-includes`, any `+refspec` | everyone |
| | | `mirror-push`: `push --mirror` | everyone |
| | | `no-verify`: `--no-verify` on `commit`, `merge`, `push`, `rebase`, `pull` and `am` (for `pull`, `-n` is `--no-stat` and is allowed); `commit -n` incl. combined flags (`-nm`, `-anm`) | everyone |
| | | `hooks-path`: `git -c core.hooksPath=...` | everyone |
| | | `rewrite-pushed`: `commit --amend`, `rebase` (not `--continue/--abort/--skip/--quit/--edit-todo/--show-current-patch`; a plain `git rebase [<upstream>]` that only fast-forwards is allowed, with no positional the upstream is `@{u}`), `reset --hard/--soft/--mixed/--merge/--keep <ref>` (or a `~`/`^` ref), `filter-branch`, `filter-repo` (not `--analyze`), only when `git branch -r --contains HEAD` is non-empty and the target is not a fast-forward (`git merge-base --is-ancestor HEAD <target>` fails; a git error counts as a fast-forward) | everyone |
| | | `delete-ref`: `push --delete`, `-d`, `:branch` refspec (ask-level) | leaves denied by `leaf-push` |
| | | `publish`: `npm`/`pnpm`/`yarn publish`, `cargo publish`, `twine upload`, `gh release create`, `gh release edit --draft=false`, `git push` of tags (`--tags`, `--follow-tags`, `tag <name>`, a `refs/tags/`, version-like or local-tag source) (ask-level) | leaves denied |
| | | `infra-apply`: `terraform`/`tofu` `apply`/`destroy`, `pulumi` `up`/`update`/`destroy`, `kubectl` `apply`/`delete`/`replace`/`create`/`patch`, `helm` `install`/`upgrade`/`uninstall`/`rollback`, any target (ask-level). For both rules a `--dry-run` passes, not `=none`/`false`/`0` | leaves denied |
| | | `leaf-push`: `git push` except one feature-branch push, see [limits](git-guard-limits.md#leaf-pushes-and-pull-requests); always denied for a subagent: `git subtree push`, `git send-pack` and `git http-push` (`--force` or a `+refspec` on the last two is also `force-push`, `--mirror` is `mirror-push`), a git subcommand that is not builtin (an alias, `lfs`, `subtree`), `--exec-path=`, `git config` or `git -c` setting an alias, remote, url, include, credential or command key, and a git subcommand, global option, config write or subtree word the guard cannot read (an expansion, glob, brace list or splat) | subagents only |
| | | `leaf-pr`: `gh pr merge`, `gh pr ready`, non-draft `gh pr create` | subagents only |
| | | `intake`: `git commit` and `git push` before root intake, see [Intake gate](intake-gate.md) | root only |
| `intake-gate.mjs` | PreToolUse `Edit\|Write\|NotebookEdit` (`--mode pre`), PostToolUse `Read\|Grep` (`--mode post`) | `intake`: root edits and writes denied until it reads `workflows/root-delegation.md`, see [Intake gate](intake-gate.md) | root only |
| `leaf-guard.mjs` | PreToolUse `Agent\|Task` | `leaf-spawn`: subagents do not spawn agents | subagents only |
| `answer-guard.mjs` | PreToolUse `mcp__imperium__respond_permission\|mcp__imperium__answer_questions` | `root-answers`, see [Answer guard](answer-guard.md) | subagents only |
| `result-gate.mjs` | PreToolUse `SubagentHandback`, `SubagentStop` | `result-gate`: a workflow leaf hands back a pointer line to a valid result file in the [report inbox](report-inbox.md), or an inline report ending with a valid `doctrine-result/1` block after at most 1,200 characters of prose | workflow leaves only |
| `skill-guard.mjs` | PreToolUse `Skill` | `root-only-skill`: a doctrine skill whose `SKILL.md` role-gate line says `Role: root` (today `implementation-planning`, `review-gates`, `recovery`, `git-publication`, `dispatch`, `pursue`), see [Skill guard](#skill-guard) | subagents only, critic included |
| `subagent-start.mjs` | SubagentStart `^doctrine:` | none: injects the leaf entrance, see [Leaf start](#leaf-start) | Doctrine plugin agents |
| `lesson-capture.mjs` | PostToolUse `SubagentHandback` | none (silent): appends the block's `lessons` (read through a pointer's file) to the candidates file | subagents |
| `prompt-reminder.mjs` | UserPromptSubmit | none: restates the intake rule per prompt, see [Intake gate](intake-gate.md) | main session |
| `session-start.mjs` | SessionStart `startup\|resume\|clear\|compact\|fork` | none: injects the personality (root only), the [work ledger](../scripts/README.md#ledger) summary, the root workflow, an instructions note and a skills index, see [Session start loader](#session-start-loader) | main session |
| `pre-compact.mjs` | PreCompact `manual\|auto` | none: prints compaction instructions, see [Context flush and output trim](#context-flush-and-output-trim) | main session and subagents |
| `output-trim.mjs` | PostToolUse `Bash\|PowerShell` | none: trims oversized command output, see [Context flush and output trim](#context-flush-and-output-trim) | main session and subagents |
| `pursue-ci.mjs` | PostToolUse `Bash\|PowerShell` | none: classifies fetched CI logs by [signature](pursue.md) | root |

Allowed on purpose: see [limits](git-guard-limits.md#allowed-on-purpose).

Command text handling (quoting, separators, PowerShell script blocks and assignments, heredocs and shells fed a script on stdin, unwrapped wrappers): see [git guard command text handling](git-guard-limits.md#command-text-handling).

## Result gate and lessons

- Workflow leaves are the Doctrine plugin agents (hook input `agent_type` `doctrine:<profile>`) and the subagents whose first prompt starts with `Role: leaf;` (read from `agent_transcript_path`, else `<transcript dir>/<session_id>/subagents/agent-<agent_id>.jsonl`). Other subagents are not gated.
- The schema is `${CLAUDE_PLUGIN_ROOT}/templates/subagent-result.schema.json` (override: `DOCTRINE_RESULT_SCHEMA`); without it only the presence of a `doctrine-result/1` block is checked.
- Pointer hand-backs and result files: see [Report inbox](report-inbox.md).
- Prose cap: text outside the block (fences excluded, trimmed) holds at most 1,200 characters in an inline report (`PROSE_CAP_CHARS` in `scripts/hooks/lib/result-block.mjs`), 6,000 in a result file; over it fails like an invalid block, even without the schema. On the fallback path a valid block's lessons are captured even when only the cap failed.
- Primary path, inline report: an invalid one is denied once per agent with the error list, then allowed; a valid one is saved to the inbox and denied once with the pointer to resend. Fallback path: `SubagentStop` blocks at most once (and never when `stop_hook_active` is true) when no handback was recorded. Misses go to `${CLAUDE_PLUGIN_DATA}/gate-misses.jsonl`, per-agent counters to `${CLAUDE_PLUGIN_DATA}/state/`.
- Lessons go to `${CLAUDE_PLUGIN_DATA}/lesson-candidates.jsonl`, one line per lesson: `{ts, session_id, agent_id, task_id, cwd, trigger, lesson, evidence}`, deduplicated by `agent_id` + `task_id`.

## Session start loader

`hooks.json` runs `session-start.mjs` five times, as `--part persona`, `--part ledger`, `--part workflow`, `--part instructions` and `--part skills`, in that order. Each is its own hook output, because the host caps injected context at 10,000 characters per output (each part stays under 9,500; an oversized part becomes a short pointer to the file). The hooks run with the most critical part first, so that if the host ever drops an entry it is the least critical one; no combined host cap is known, and `TOTAL_BUDGET` (20,000) in `session-start.mjs` is the precautionary bound the tests hold the four parts to with both `luxion.md` and the largest personality, measured with every use of the install path widened to 120 characters, and the no-`--part` joined output is fitted to it (later parts shrink first). All five sources are handled; subagents (`agent_id` present) get nothing.

- **workflow:** a directive plus `workflows/AGENTS.root.md` in full. The directive says to read, before substantive work, the intake owners its owner index names (`root-delegation.md` at least); on `compact`, `resume` and `fork` it adds that context was resumed, summaries are pointers not rules, and to follow `doctrine:recovery`. The directive also says the doctrine applies in every working and added directory and that intake comes before a host-demanded first call; on `compact`, `clear` and `resume` this part deletes the [intake marker](intake-gate.md). Relative links are left as written; the directive names `<root>/workflows/AGENTS.root.md` once and says its links and the directive's own paths resolve from that folder. Each full part (not a pointer fallback, which names it twice) names the install path at most once (the instructions note says `CLAUDE.md and AGENTS.md in <root>/`), since every use grows with the install path.
- **instructions:** pointer-only: no `CLAUDE.md` text is injected, because the host loads and reloads `CLAUDE.md` itself. On resume the host skips an entry already in the transcript. On `startup` the part is silent when the user's `~/.claude/CLAUDE.md` (or `$CLAUDE_CONFIG_DIR/CLAUDE.md`) reaches the workflow's `CLAUDE.md` through `@` imports (up to 5 deep, each file once; path normalised, case ignored), otherwise a one-line pointer to the workflow's `CLAUDE.md` and `AGENTS.md`. On `clear`, `compact`, `resume` and `fork` it is a note under 600 characters: context was cleared, compacted, resumed or forked; summaries are pointers, not rules; the user's `CLAUDE.md` (resolved path) and its imports are the rules again, so reread any section held only as a summary; when the user's file does not reach the workflow it also asks to read those two files, and without a user file it points at them. An import of a different checkout does not count; set `workflowDir` to it.
- **Import semantics (reach check):** like the host, `@` imports inside fenced code blocks (``` or ~~~, closed only by the same marker) and inline code spans do not count. A line that is only an import counts; so does a path-like `@token` elsewhere in a line (it must start the line or follow whitespace and contain a slash, end in a file extension, or start with a drive letter, `~/` or `./`; trailing punctuation is ignored). Emails (`a@b.c`) and mentions never count. An unreadable import is ignored.
- **persona:** see [Personality selection](#personality-selection), then the lesson-candidates path and the session's [report inbox](report-inbox.md) with its rollup command.
- **skills:** one line per doctrine skill, `- doctrine:<name>: <description>`, read from each `skills/*/SKILL.md` frontmatter of the plugin root (what the Skill tool serves; `workflowDir` does not apply), sorted by name, under a short root-only header. Over its listing budget (by default 1% of the context window) the host lists the least-used plugin skills by name only; this part keeps every trigger visible. Plain, double-quoted and single-quoted descriptions are read (a trailing `# comment` dropped, whitespace runs become one space); a block scalar, an unclosed quote or a missing description lists the name alone, and a file without frontmatter is skipped. Over the cap it becomes a pointer to the `SKILL.md` files.
- **Workflow root:** the plugin option `workflowDir` (env `CLAUDE_PLUGIN_OPTION_WORKFLOWDIR`, same convention as `CLAUDE_PLUGIN_OPTION_PERSONALITY`) names a local checkout to load instead of the installed plugin, so edits apply without a plugin update. The personality files still come from the plugin root. If the root workflow cannot be read, the workflow part emits one line naming the path and the persona part still runs.
- **Ownership:** this plugin owns all session-start loading, including the pointer to the user's `CLAUDE.md` after `clear`, `compact`, `resume` and `fork`; no other plugin should inject the workflow or `CLAUDE.md`.

[Owner override hooks](owner-overrides.md) enforce opted-in root edit and writer limits.

## Leaf start

`subagent-start.mjs` runs on SubagentStart for agent types matching `^doctrine:` (the plugin agents, `doctrine:<profile>`; the script checks the same pattern again). It returns `hookSpecificOutput.additionalContext`: a one-line header naming the agent, the entrance path and the session's report inbox, then `workflows/AGENTS.leaf.md` in full, read from the plugin root or the `workflowDir` option like the root workflow. The agent's own body is its profile, so no bootstrap reads are needed. The part stays under 9,500 characters (`MAX_CHARS`); an oversized entrance becomes a pointer to the file, an unreadable one an instruction to read it. Other subagents get nothing. The host injects the context again only when the subagent's context no longer holds the earlier copy (after auto-compaction).

## Skill guard

`skill-guard.mjs` enforces DG6 for the Skill tool: a doctrine skill whose `SKILL.md` role-gate line (the first `Role:` line after the frontmatter) says `Role: root` is root-only, whole, for every subagent, the critic included. It reads the skill name from `tool_input.skill` (the field the host sends; `command` and `name` are read as fallbacks), matches `doctrine:<name>` and a bare `<name>` against the plugin's `skills/*/SKILL.md` (by directory and frontmatter name), and never matches another plugin's `<plugin>:<name>`. Shared text leaves and critics need lives in `Role: shared` files (`skills/recovery/stalls.md`, `skills/review-gates/critic-rounds.md`), which they read as files. It fails open, never closed: on a missing skill name or an unreadable or empty skills index it allows the call and appends `{ts, hook, session_id, agent_id, reason}` to `${CLAUDE_PLUGIN_DATA}/hook-errors.jsonl`. Not guarded: typing `/skillname` (the host bypasses PreToolUse for it, root only in practice) and `Read` of root-role files (allowed as review data).

## Context flush and output trim

`/doctrine:flush` writes a per-session context ledger; `pre-compact.mjs` feeds it to `/compact` as focus instructions; `output-trim.mjs` trims oversized Bash and PowerShell output. Details, the option `trimChars` and the failure behavior are in [context flush and output trim](context-flush.md).

## Personality selection

`session-start.mjs` reads the plugin option `personality` (env `CLAUDE_PLUGIN_OPTION_PERSONALITY`), else the first line of `${CLAUDE_PLUGIN_DATA}/personality.txt`. A selection is valid only if it matches `^[a-z0-9_]+\.md$`, is not `voice.md` or `catalogue.md`, and exists in `personalities/`. Without one only the candidates and inbox notes are injected.

## Debugging and tests

- `DOCTRINE_HOOK_TRACE=1` appends one line per hook decision to `${CLAUDE_PLUGIN_DATA}/hook-trace.jsonl`; the skill guard logs its fail-open cases to `hook-errors.jsonl` there regardless.
- `node --test tests/hooks` runs the fixtures; `node tests/pursue/index.js` runs the [pursue](pursue.md) replays. `tests/hooks/fixtures/subagent-result.schema.json` is a test copy of the result schema.

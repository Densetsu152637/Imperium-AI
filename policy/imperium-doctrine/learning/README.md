# Failure catalog maintenance

Role: root. Lane: core. Load when: looking up or maintaining failure lessons.

This guide owns selection and maintenance of reusable failure lessons. Task-local state remains in [coordination records](../skills/dispatch/coordination.md#context-lifecycle). Entry fields are defined only in the [entry template](../templates/failure-entry.md).

## Using lessons

- At dispatch, scan the [catalog index](failure-catalog.md#index) for matching task/environment symptoms, load only relevant entries, verify applicability, and pass IDs/paths in the assignment brief.
- Lessons are fallible evidence subject to [shared instruction priority](../AGENTS.md#scope-and-policy-ownership). Recheck matching conditions and invalidation criteria against current sources before applying a correction.

## Capturing candidates

- Where the host has a lesson hook (the path below is the plugin-data variable; the host adapter names its concrete control), it appends each returned lesson to `${CLAUDE_PLUGIN_DATA}/lesson-candidates.jsonl`, one JSON line per lesson (`ts`, `session_id`, `agent_id`, `task_id`, `cwd`, `trigger`, `lesson`, `evidence`). The path is also injected into root's session at start. The file is user-local and never committed.
- Root triages the candidates at close, in the [review-gate learning step](../workflows/root-review.md#learning). Each line becomes one of: an entry in [failure-catalog.md](failure-catalog.md) written with the [entry template](../templates/failure-entry.md) (workflow policy, reusable across users); an entry in Claude Code auto memory (the lesson is specific to this user or machine, not workflow policy); or dropped (transient, duplicate or unsupported). Delete every triaged line from the candidates file.

## Maintaining lessons

- A leaf returns candidate lessons in the `lessons` array of its [structured result](../templates/subagent-result.md#compact-schema). Root triages them and assigns a single catalog writer when reusable learning is in scope.
- Root review-gate findings are also a lesson source ([root review](../workflows/root-review.md#learning)). Prefer recurring patterns or costly avoidable failures; consolidate duplicates by cause and applicability. Do not promote transient errors or unsupported opinion.
- Complete the linked entry template. Distinguish observed facts, hypothesized causes, and proposed corrections. Mark a correction verified only after the recorded procedure passes against an identified revision/environment under [validation rules](../guides/validation.md#shared-validation-rules).
- Keep a small reproducible verification procedure. Promote a lesson into policy only when evidence supports broad applicability and policy editing is authorized.
- Refine by use: treat each run of an agent profile, a local model or the agent harness as an experiment. Note where it fails (tool errors, loops, false "done", lost context), form a theory, test it on the next suitable task and land the fix in the profile or harness through the usual PR, critic and CI path. Where the user owns the profile, do not ask first. Keep a running findings list in the checkpoint and name the profile or harness each finding belongs to.
- Recheck entries when assumptions change. Mark stale corrections candidate or superseded and link replacements; disclose inaccessible evidence.
- Use evidence locators, not raw logs. Sanitize under [secret handling](../skills/environment-configuration/SKILL.md#secret-handling) and omit unrelated personal data.
- Redact before promoting a candidate into the catalog: user names, absolute home paths (write `<user>` or a repository-relative path), email addresses, tokens and other secrets; a candidate's `cwd` and `evidence` are the usual source. A documented example path that must stay literal carries `<!-- example-path -->` on its line. `node scripts/check-docs.mjs` fails on unredacted ones in `failure-catalog.md`. The same scan covers its topical parts (`failure-catalog-ci.md`); a catalog that outgrows its size budget moves entries into a topical part linked from the main index, keeping their IDs.
- Use stable IDs such as `FAIL-001` and keep index links current. Split large catalogs into topical files without changing stable IDs.

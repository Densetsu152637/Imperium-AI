# Owner overrides

Role: shared. Lane: core. Load when: routing code fixes, dispatching writers or coordinating builds.

The owner can put any of these standalone lines in `local-paths/overrides.md`. Omitted keys retain Doctrine defaults.

```markdown
root_edits_code: false
implementers_per_repo: 1
```

- `root_edits_code` accepts true or false. False routes code changes, including small review and CI fixes, to a local mechanical fixer or the repository implementer. Root can still edit Markdown, reStructuredText and AsciiDoc, including the roadmap. Claude Code checks Edit, Write and NotebookEdit. Codex checks apply_patch when the bundled hook is trusted.
- `implementers_per_repo` accepts a positive integer. Count implementers, testers and local mechanical fixers working in the same repository, including worktrees and Imperium sessions with write access. Give each writer a standalone `repo: owner/repository` or `repo: repository` line in its dispatch prompt and use the same identifier for every worktree. Claude Code enforces the cap. Elsewhere root checks active writers before dispatch or resume.
- The builds_use_hardware&#95;lock key accepts true or false. False skips Doctrine-managed lease acquisition and coordination for builds. Existing host lock enforcement and the ordinary CI-first rules still apply.

Claude Code resolves this file under the configured workflow directory, or the Doctrine plugin directory by default. On other hosts use the Doctrine installation directory. Keep the file owner-managed and gitignored.

Pass the stable repository identifier as `repoKey` to the implement-node and fix-round workflows when the writer cap is enabled. Review-fix and swarm-roadmap accept a repoKeys mapping from their repository names to stable identifiers. Capture-rule and land-chain accept repoKey for their single repository. For other writer routes, include the identifier in the brief itself.

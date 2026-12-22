# Onboarding to a repository

Role: shared. Lane: core. Load when: doing first work in a repository whose build, test and conventions are not yet known in this task.

- Read the project instructions (`CLAUDE.md`, `AGENTS.md`, `CONTRIBUTING`), the README, the package or build manifests and the CI workflow files before changing anything; CI shows the commands the project actually trusts.
- Run the baseline checks (build, lint, tests) on the unchanged revision, or the subset CI runs, and record preexisting failures with their output, so later failures are judged against them.
- Note the conventions the code already follows (layout, naming, error handling, test style) from a few representative files, and follow them under [coding standards](${CLAUDE_PLUGIN_ROOT}/skills/coding/SKILL.md#apply-these-rules).
- Report a short command map (install, build, test, lint, run) with the evidence for each. Adding it to the project's instructions file is a proposal for the user to approve, not a change to make on your own.

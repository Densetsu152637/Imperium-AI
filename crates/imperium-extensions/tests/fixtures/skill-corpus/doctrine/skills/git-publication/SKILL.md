---
name: git-publication
description: "Pushes, pull requests and merges: starting-on-main authorization, root session-end push, PR and merge rules. Root only pushes."
---

# Git publication

Establish starting-branch evidence during local preflight; switching branches later grants no starting-main authority.

## Starting-on-main authorization

Root, whose assigned checkout is already on `main` at the start of its work (including when `main` is the default branch), may push validated, committed work to `origin/main` without further permission. Leaves never push, whatever their starting branch or assignment; a hook denies `git push` inside subagents. A leaf commits and returns its result, and root pushes the accepted work once root records it `accepted` and root's [review gates](${CLAUDE_PLUGIN_ROOT}/workflows/root-review.md#gates) have passed or do not apply. Normal fast-forward pushes only: explicit no-push instructions, required checks, branch protections, and higher-priority or host restrictions still apply.

## Root session-end push

When finishing a session with repository work, root must push all commits reachable from the branch being worked on to the same branch on `origin`, including commits that predate the current task. This is the default push authorization; explicit no-push instructions and higher-priority or host restrictions take precedence. Leaves never push: they return committed results for root to review, integrate and push (see [starting-on-main authorization](#starting-on-main-authorization)).

1. Complete required integration, validation, reviews, task-owned commits, and worktree reconciliation. Confirm the checkout, branch, commit SHA, and `origin` URL under [scope and preflight](${CLAUDE_PLUGIN_ROOT}/guides/git-usage.md#scope-and-preflight); if the destination is unclear, do not choose another branch or remote.
2. Push only that branch with an explicit destination, for example `git push origin "HEAD:refs/heads/<branch>"` (replace `<branch>`). If upstream tracking is missing, add `--set-upstream` to this same push. Never use `--all`, `--mirror`, tag pushes, or force options for this default.
3. Verify the matching `origin` branch contains the final local commit; report branch, SHA, and outcome. A rejected or unverified push is not completion.
4. If a missing remote, detached HEAD, authentication, permissions, non-fast-forward rejection, protection, no-push instruction, or another blocker prevents the push, preserve local commits and report the blocker, unpushed SHA(s), and recovery owner. Do not bypass restrictions, rewrite shared history, or substitute another destination.

## Pull requests and merge rules

- When creating or changing workflow files, load [GitHub Actions guidance](${CLAUDE_PLUGIN_ROOT}/guides/github-actions.md).
- Use the repository's PR template when present; otherwise describe the problem, resulting behavior, context, validation, and remaining limitations.
- Required CI/CD checks, including configured GitHub Actions, must pass for the revision being merged. Local checks do not replace required CI; unavailable checks are unverified, not passed.
- Local act fallback: only when hosted GitHub Actions checks did not run or failed for a recorded cause outside the revision (runner outage, billing, quota), a merge or push may proceed if every required job passes in a [local act rehearsal](${CLAUDE_PLUGIN_ROOT}/guides/github-actions-local.md) of that exact revision. Record the revision, each job's local result and the hosted failure cause, and report that hosted CI did not pass. It never applies when the failure reproduces in act or when branch protection requires the hosted check. Branch protections, required reviews and explicit user instructions still apply.
- <a id="default-merge"></a>**Default merge.** Agents may accept and merge any PR, including one they authored, without a separate human approval: once required checks pass and root's [review gates](${CLAUDE_PLUGIN_ROOT}/workflows/root-review.md#gates) have passed or do not apply, merge it with the repository's merge method. Hold a PR open instead only when the user asks for it not to be merged immediately (for example "don't merge", "leave it open for review", "hold"); then report the PR URL and that it awaits the user. Repository-mandated reviews and branch protections still apply; if one blocks the merge (for example GitHub refusing self-approval), report the blocker rather than bypassing it.
- Keep PR title and description aligned with the final diff. Do not message reviewers unless authorized.
- After confirmed merge, retire the task-owned worktree under [safe cleanup](${CLAUDE_PLUGIN_ROOT}/guides/git-worktrees.md#safe-cleanup), then delete its source branch when no longer needed under the cleanup order. Preserve branches still used by another stream; record anything deferred as `retained`. Worktree retirement also applies to preserved results that need no PR merge.

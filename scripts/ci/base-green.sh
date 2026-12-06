#!/usr/bin/env bash
# Print `true` when the commit a change branched from passed CI on GitHub, else `false`. detect.sh
# asks this only for a documentation-only change, which may then skip the build and test jobs.
# The commit is the merge base of BASE_SHA (the base branch) and HEAD_SHA (the change), read from
# GitHub's compare API. It passed when either:
#   1. its own `CI gate` check run completed with success (a docs change stacked on a feature
#      branch, whose merge base is that branch's tested head), or
#   2. it has no `CI gate` that succeeded or failed (pushes to experimental cancel each other's
#      runs), and it is the merge commit of a pull request into BASE_REF whose own `CI gate`, on
#      the pull request's head, completed with success. Every commit on experimental is a pull
#      request merged after its gate passed.
# Only `CI gate` counts, so an informational check cannot force a full run. A gate of the merge
# base that completed with any other conclusion than success or cancelled answers `false`, even
# beside a passed one.
# Anything else, including an API error, a missing token or input, a gate still in progress or no
# pull request found, prints `false`, so the full checks run. Never fails: the answer is the output.
# Inputs: GITHUB_REPOSITORY (owner/name), BASE_SHA, HEAD_SHA, BASE_REF (branch name or
# refs/heads/ ref), GH_TOKEN; GH names the gh binary (test-detect.sh points it at a stub).
set -uo pipefail

gh_bin="${GH:-gh}"
sha_re='^[0-9a-f]{40}$'
repo=''

# The status and conclusion of each `CI gate` check run (the latest attempt) on a commit.
gates() {
  "$gh_bin" api --paginate "repos/$repo/commits/$1/check-runs?check_name=CI%20gate&per_page=100" \
    --jq '.check_runs[] | "\(.status) \(.conclusion)"'
}

check() {
  local base="${BASE_SHA:-}" head="${HEAD_SHA:-}" base_ref="${BASE_REF:-}"
  local merge_base own pr_head pr_gates
  base_ref="${base_ref#refs/heads/}"
  repo="${GITHUB_REPOSITORY:-}"
  if [ -z "$repo" ] || [ -z "$base_ref" ] || ! [[ "$base" =~ $sha_re ]] || ! [[ "$head" =~ $sha_re ]]; then
    echo "base-green: missing repository, base branch or commit" >&2
    return 1
  fi
  merge_base="$("$gh_bin" api "repos/$repo/compare/$base...$head?per_page=1" --jq '.merge_base_commit.sha')" || return 1
  if ! [[ "$merge_base" =~ $sha_re ]]; then
    echo "base-green: no merge base" >&2
    return 1
  fi
  echo "base-green: merge base $merge_base" >&2

  # 1. The merge base's own gate. A failed one wins over a passed one (a push and a pull request
  # may both have run it).
  own="$(gates "$merge_base")" || return 1
  if printf '%s\n' "$own" | grep -E '^completed ' | grep -vqxE 'completed (success|cancelled)'; then
    echo "base-green: its own CI gate did not pass" >&2
    return 1
  fi
  if printf '%s\n' "$own" | grep -qx 'completed success'; then
    echo "base-green: its own CI gate passed" >&2
    return 0
  fi

  # 2. The pull request merged into the base branch as this commit, and that pull request's gate.
  pr_head="$("$gh_bin" api "repos/$repo/commits/$merge_base/pulls" --jq \
    ".[] | select(.merged_at != null and .merge_commit_sha == \"$merge_base\" and .base.ref == \"$base_ref\") | .head.sha")" ||
    return 1
  pr_head="$(printf '%s\n' "$pr_head" | head -n 1)"
  if ! [[ "$pr_head" =~ $sha_re ]]; then
    echo "base-green: no passed CI gate and no merged pull request for it" >&2
    return 1
  fi
  pr_gates="$(gates "$pr_head")" || return 1
  if printf '%s\n' "$pr_gates" | grep -qx 'completed success'; then
    echo "base-green: the pull request that produced it passed its CI gate on $pr_head" >&2
    return 0
  fi
  echo "base-green: the pull request's CI gate on $pr_head did not pass" >&2
  return 1
}

if check; then echo true; else echo false; fi

#!/usr/bin/env bash
# Print `true` when the commit a change branched from passed CI on GitHub, else `false`. detect.sh
# asks this only for a documentation-only change, which may then skip the build and test jobs.
# The commit is the merge base of BASE_SHA (the base branch) and HEAD_SHA (the change), read from
# GitHub's compare API. It passed when either:
#   1. its own `CI gate` check run completed with success (a docs change stacked on a feature
#      branch, whose merge base is that branch's tested head), or
#   2. it has no finished `CI gate` of its own (none, still running, or only cancelled: a queued
#      push run on experimental is cancelled when a newer push supersedes it), and exactly one pull
#      request into BASE_REF was merged as this commit, and that pull request's `CI gate` on its
#      head completed with success. Every commit on experimental is a pull request merged after
#      its gate passed.
# Only `CI gate` and `CI gate (experimental)` count. Staging pushes use `CI gate (staging)`.
# A gate that completed with any other conclusion than success, skipped or cancelled answers
# `false`, even beside a passed one.
# Anything else, including an API error, a missing token or input, a pull request gate that was
# cancelled or still runs, or no single matching pull request, prints `false`, so the full checks
# run. Never fails: the answer is the output.
# Inputs: GITHUB_REPOSITORY (owner/name), BASE_SHA, HEAD_SHA, BASE_REF (branch name or
# refs/heads/ ref), GH_TOKEN; GH names the gh binary (test-detect.sh points it at a stub).
set -uo pipefail

gh_bin="${GH:-gh}"
sha_re='^[0-9a-f]{40}$'
repo=''

# The status and conclusion of each gate check run (the latest attempt) on a commit: `CI gate`, and
# `CI gate (experimental)`, the gate of a pull request into experimental (ci.yml's gate-any-os).
gates() {
  local name
  for name in 'CI%20gate' 'CI%20gate%20%28experimental%29'; do
    "$gh_bin" api --paginate "repos/$repo/commits/$1/check-runs?check_name=$name&per_page=100" \
      --jq '.check_runs[] | select(.name == "CI gate" or .name == "CI gate (experimental)") | "\(.status) \(.conclusion)"' || return 1
  done
}

# What a commit's gate runs say: `none` (pending) when any has not completed, else `failed` when
# any completed with another conclusion than success, cancelled or skipped (a pull request into
# experimental skips the `CI gate` job that does not apply to it, see ci.yml's gate-any-os) it wins
# over a passed one beside it: a push and a pull request may both have run it), else `passed` when one completed
# with success, else `none` (no run, or only cancelled or skipped ones).
verdict() {
  if grep -v '^$' <<< "$1" | grep -qv '^completed '; then
    echo none
  elif grep -E '^completed ' <<< "$1" | grep -vqxE 'completed (success|cancelled|skipped)'; then
    echo failed
  elif grep -qx 'completed success' <<< "$1"; then
    echo passed
  else
    echo none
  fi
}

check() {
  local base="${BASE_SHA:-}" head="${HEAD_SHA:-}" base_ref="${BASE_REF:-}"
  local merge_base own pulls pr_head
  base_ref="${base_ref#refs/heads/}"
  repo="${GITHUB_REPOSITORY:-}"
  if ! [[ "$repo" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]] || ! [[ "$base_ref" =~ ^[A-Za-z0-9._/-]+$ ]] ||
    ! [[ "$base" =~ $sha_re ]] || ! [[ "$head" =~ $sha_re ]]; then
    echo "base-green: missing or unexpected repository, base branch or commit" >&2
    return 1
  fi
  merge_base="$("$gh_bin" api "repos/$repo/compare/$base...$head?per_page=1" --jq '.merge_base_commit.sha')" || return 1
  if ! [[ "$merge_base" =~ $sha_re ]]; then
    echo "base-green: no merge base" >&2
    return 1
  fi
  echo "base-green: merge base $merge_base" >&2

  # 1. The merge base's own gate.
  own="$(gates "$merge_base")" || return 1
  case "$(verdict "$own")" in
    passed)
      echo "base-green: its own CI gate passed" >&2
      return 0
      ;;
    failed)
      echo "base-green: its own CI gate did not pass" >&2
      return 1
      ;;
  esac

  # 2. No finished gate of its own: the one pull request merged into the base branch as this
  # commit, and that pull request's gate on its head.
  pulls="$("$gh_bin" api --paginate "repos/$repo/commits/$merge_base/pulls?per_page=100" --jq \
    ".[] | select(.merged_at != null and .merge_commit_sha == \"$merge_base\" and .base.ref == \"$base_ref\") | .head.sha")" ||
    return 1
  if [ "$(grep -c . <<< "$pulls")" != 1 ]; then
    echo "base-green: no finished CI gate, and not exactly one pull request merged as it" >&2
    return 1
  fi
  pr_head="$pulls"
  if ! [[ "$pr_head" =~ $sha_re ]]; then
    echo "base-green: unexpected pull request head" >&2
    return 1
  fi
  if [ "$(verdict "$(gates "$pr_head")")" = passed ]; then
    echo "base-green: the pull request that produced it passed its CI gate on $pr_head" >&2
    return 0
  fi
  echo "base-green: the pull request's CI gate on $pr_head did not pass" >&2
  return 1
}

if check; then echo true; else echo false; fi

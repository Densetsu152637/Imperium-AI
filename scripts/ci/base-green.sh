#!/usr/bin/env bash
# Print `true` when the commit a change branched from passed CI on GitHub, else `false`. detect.sh
# asks this only for a documentation-only change, which may then skip the build and test jobs.
# The commit is the merge base of BASE_SHA (the base branch) and HEAD_SHA (the change), read from
# GitHub's compare API. It passed when it has at least one check run, a `CI gate` check run that
# succeeded, every check run completed as success, skipped or neutral, and its commit statuses (if
# any) are success. Anything else, including an API error, a missing token or input, or a run
# still in progress, prints `false`, so the full checks run. Never fails: the answer is the output.
# Inputs: GITHUB_REPOSITORY (owner/name), BASE_SHA, HEAD_SHA, GH_TOKEN; GH names the gh binary
# (test-detect.sh points it at a stub).
set -uo pipefail

gh_bin="${GH:-gh}"
sha_re='^[0-9a-f]{40}$'

check() {
  local repo="${GITHUB_REPOSITORY:-}" base="${BASE_SHA:-}" head="${HEAD_SHA:-}" merge_base runs status
  if [ -z "$repo" ] || ! [[ "$base" =~ $sha_re ]] || ! [[ "$head" =~ $sha_re ]]; then
    echo "base-green: missing repository or commit" >&2
    return 1
  fi
  merge_base="$("$gh_bin" api "repos/$repo/compare/$base...$head?per_page=1" --jq '.merge_base_commit.sha')" || return 1
  if ! [[ "$merge_base" =~ $sha_re ]]; then
    echo "base-green: no merge base" >&2
    return 1
  fi
  echo "base-green: merge base $merge_base" >&2
  # One line per check run (the latest attempt of each): name, status and conclusion.
  runs="$("$gh_bin" api --paginate "repos/$repo/commits/$merge_base/check-runs?per_page=100" \
    --jq '.check_runs[] | "\(.name)\t\(.status)\t\(.conclusion)"')" || return 1
  if [ -z "$runs" ]; then
    echo "base-green: no check runs on the merge base" >&2
    return 1
  fi
  if ! printf '%s\n' "$runs" | grep -qxF "$(printf 'CI gate\tcompleted\tsuccess')"; then
    echo "base-green: no successful CI gate on the merge base" >&2
    return 1
  fi
  local bad
  bad="$(printf '%s\n' "$runs" | grep -vE $'\tcompleted\t(success|skipped|neutral)$' | head -n 1 || true)"
  if [ -n "$bad" ]; then
    echo "base-green: not passed: $bad" >&2
    return 1
  fi
  # Commit statuses (other integrations): none, or a combined success.
  status="$("$gh_bin" api "repos/$repo/commits/$merge_base/status" --jq '"\(.total_count) \(.state)"')" || return 1
  case "$status" in
    "0 "* | *" success") ;;
    *)
      echo "base-green: commit statuses: $status" >&2
      return 1
      ;;
  esac
  return 0
}

if check; then echo true; else echo false; fi

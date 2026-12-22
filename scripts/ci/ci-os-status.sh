#!/usr/bin/env bash
# Wait until CI on a pushed commit decides one OS, and report it: ci-os-status.sh <sha> <os>
# Reads the commit's experimental push CI and its jobs through the GitHub API with actions: read.
# CI_RUN_ID pins the triggering run for an automatic release. Manual runs look up the branch push.
# Uses ci-os-verdict.sh with this checkout's ci.yml job list (ci-expected-jobs.sh). The OS is
# decided as soon as its own jobs and the shared
# ones have finished, without waiting for the other OSes. Polls every CI_POLL_SECONDS (60) for at
# most CI_WAIT_MINUTES (150); an OS still undecided then counts as not passed.
# Writes `passed=true` or `passed=false` to $GITHUB_OUTPUT and a line to the step summary.
set -euo pipefail

sha="$1" os="$2"
repo="${GITHUB_REPOSITORY:?}"
trigger_run_id="${CI_RUN_ID:-}"
here="$(cd "$(dirname "$0")" && pwd)"
wait_minutes="${CI_WAIT_MINUTES:-150}"
interval="${CI_POLL_SECONDS:-60}"
deadline=$(($(date +%s) + wait_minutes * 60))
out="${GITHUB_OUTPUT:-/dev/stdout}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"

case "$os" in
  linux | windows | macos) ;;
  *) echo "::error::unknown OS '$os'" >&2; exit 1 ;;
esac
if ! [[ "$sha" =~ ^[0-9a-f]{40}$ ]] || ! [[ -z "$trigger_run_id" || "$trigger_run_id" =~ ^[0-9]+$ ]]; then
  echo "::error::Invalid commit SHA or triggering CI run ID" >&2
  exit 1
fi
expected="$(bash "$here/ci-expected-jobs.sh" | jq -R . | jq -s .)"

find_run() {
  if [ -n "$trigger_run_id" ]; then
    gh api "repos/$repo/actions/runs/$trigger_run_id" | jq '[.]'
  else
    gh api "repos/$repo/actions/workflows/ci.yml/runs?branch=experimental&head_sha=$sha&event=push&per_page=20" |
      jq '.workflow_runs'
  fi | jq --arg sha "$sha" --arg repo "$repo" --arg run_id "$trigger_run_id" '
    [.[] | select(.head_sha == $sha and .head_branch == "experimental" and .event == "push"
      and .head_repository.full_name == $repo
      and ((.path // "") | split("@")[0]) == ".github/workflows/ci.yml"
      and ($run_id == "" or (.id | tostring) == $run_id))]
    | max_by(.id) | if . == null then null else {id, status, html_url} end'
}

while :; do
  run="$(find_run)"
  jobs='[]'
  if [ "$run" != null ]; then
    id="$(jq -r .id <<< "$run")"
    jobs="$(gh api --paginate "repos/$repo/actions/runs/$id/jobs?filter=latest&per_page=100" \
      --jq '.jobs[] | {name, status, conclusion}' | jq -s .)"
  fi
  line="$(jq -n --argjson run "$run" --argjson jobs "$jobs" --argjson expected "$expected" \
    '{run: $run, jobs: $jobs, expected: $expected}' | bash "$here/ci-os-verdict.sh" | grep "^$os ")"
  read -r _ verdict reason <<< "$line"
  if [ "$verdict" != wait ]; then break; fi
  if [ "$(date +%s)" -ge "$deadline" ]; then
    verdict=fail reason="CI did not decide $os within $wait_minutes minutes"
    break
  fi
  echo "Waiting for CI's $os jobs on $sha"
  sleep "$interval"
done

url="$(jq -r '.html_url // "no CI run found"' <<< "$run")"
if [ "$verdict" = pass ]; then
  echo "passed=true" >> "$out"
  echo "- $os: CI passed ($url); published once its bundles are built" >> "$summary"
else
  echo "passed=false" >> "$out"
  echo "::warning::$os is not published for this build: CI did not pass ($reason). Its installs stay on their last good build."
  echo "- $os: **not published**, CI did not pass: $reason ($url). Its installs stay on their last good build." >> "$summary"
fi

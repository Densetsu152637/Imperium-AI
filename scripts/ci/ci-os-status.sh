#!/usr/bin/env bash
# Wait for CI on a pushed commit and report, per OS family, whether it passed:
#   ci-os-status.sh <sha>
# Reads the CI workflow run of the commit's push and its jobs through the GitHub API (read only;
# needs GH_TOKEN with actions: read). Polls until every family is decided (ci-os-verdict.sh) or
# CI_WAIT_MINUTES (default 150) pass; a family still undecided then counts as not passed.
# Writes `linux=`, `windows=` and `macos=` (true or false) to $GITHUB_OUTPUT and a table to the
# step summary.
set -euo pipefail

sha="$1"
repo="${GITHUB_REPOSITORY:?}"
here="$(cd "$(dirname "$0")" && pwd)"
wait_minutes="${CI_WAIT_MINUTES:-150}"
interval="${CI_POLL_SECONDS:-60}"
deadline=$(($(date +%s) + wait_minutes * 60))
out="${GITHUB_OUTPUT:-/dev/stdout}"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"

while :; do
  run="$(gh api "repos/$repo/actions/workflows/ci.yml/runs?head_sha=$sha&event=push&per_page=20" \
    --jq '[.workflow_runs[]] | max_by(.id) // null | if . == null then null else {id, status, conclusion, html_url} end')"
  jobs='[]'
  if [ "$run" != null ]; then
    id="$(jq -r .id <<< "$run")"
    jobs="$(gh api --paginate "repos/$repo/actions/runs/$id/jobs?filter=latest&per_page=100" \
      --jq '.jobs[] | {name, status, conclusion}' | jq -s .)"
  fi
  verdicts="$(jq -n --argjson run "$run" --argjson jobs "$jobs" '{run: $run, jobs: $jobs}' |
    bash "$here/ci-os-verdict.sh")"
  if ! grep -q ' wait$' <<< "$verdicts"; then break; fi
  if [ "$(date +%s)" -ge "$deadline" ]; then
    verdicts="$(sed "s/ wait\$/ fail CI did not finish within $wait_minutes minutes/" <<< "$verdicts")"
    break
  fi
  echo "Waiting for CI on $sha: $(tr '\n' ';' <<< "$verdicts")"
  sleep "$interval"
done

url="$(jq -r '.html_url // "no CI run found"' <<< "$run")"
{
  echo "### CI for $sha"
  echo
  echo "CI run: $url"
  echo
  echo "| OS | CI | Published |"
  echo "| -- | -- | --------- |"
} >> "$summary"
while read -r family verdict reason; do
  if [ "$verdict" = pass ]; then
    echo "$family=true" >> "$out"
    echo "| $family | passed | yes, once its bundles are built |" >> "$summary"
  else
    echo "$family=false" >> "$out"
    echo "::warning::$family is not published for this build: CI did not pass ($reason). Its installs stay on their last good build."
    echo "| $family | not passed: $reason | no; installs stay on their last good build |" >> "$summary"
  fi
done <<< "$verdicts"

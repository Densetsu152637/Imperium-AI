#!/usr/bin/env bash
# Name the jobs of a workflow run that failed, with their OS and the commit, so a failing post-merge
# check is found at once: a table in the run's step summary and one error annotation per job.
#   failed-jobs.sh
# Env: REPO, RUN_ID, GH_TOKEN (gh reads the run's jobs; actions: read), SHA (the commit), WORKFLOW
#      (the label in the heading, default the run), SELF (a job name to leave out, the job this runs
#      in). Test hook: JOBS_FILE holds a JSON array of {name, conclusion, html_url, labels} instead of
#      the API. The OS is the runner's label (windows, macos, ubuntu), else the job name; a job with
#      neither is "any". The aggregate jobs (`CI gate*`, stable-markers) are left out: they only repeat
#      what failed. It never fails the job it runs in: the run's own status is the gate's.
set -euo pipefail

summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
sha="${SHA:-unknown}"
short="${sha:0:9}"
workflow="${WORKFLOW:-run}"
self="${SELF:-}"

if [ -n "${JOBS_FILE:-}" ]; then
  jobs="$(cat "$JOBS_FILE")"
else
  jobs="$(gh api --paginate "repos/${REPO:?}/actions/runs/${RUN_ID:?}/jobs?filter=latest&per_page=100" \
    --jq '.jobs[] | {name, conclusion, html_url, labels}' | jq -s .)"
fi

failed="$(jq -r --arg self "$self" '
  def os:
    ((.labels // []) | join(" ") | ascii_downcase) as $l
    | (.name | ascii_downcase) as $n
    | if ($l | test("windows")) or ($n | test("windows")) then "windows"
      elif ($l | test("macos")) or ($n | test("macos")) then "macos"
      elif ($l | test("ubuntu|linux")) or ($n | test("ubuntu|linux")) then "linux"
      else "any" end;
  .[]
  | select(.conclusion == "failure" or .conclusion == "timed_out" or .conclusion == "cancelled")
  | select(.name != $self and (.name | test("^(CI gate|stable[- ]markers)"; "i") | not))
  | [.name, os, .conclusion, (.html_url // "")] | @tsv' <<< "$jobs")"

{
  echo "### Failed jobs: $workflow on $short"
  echo
  if [ -z "$failed" ]; then
    echo "No job failed."
  else
    echo "| Job | OS | Result | Log |"
    echo "| --- | --- | --- | --- |"
    while IFS=$'\t' read -r name os conclusion url; do
      echo "| $name | $os | $conclusion | $url |"
    done <<< "$failed"
  fi
} >> "$summary"

if [ -n "$failed" ]; then
  while IFS=$'\t' read -r name os conclusion url; do
    echo "::error title=$workflow: $name failed on $os::$name ($os) $conclusion on commit $short: $url"
  done <<< "$failed"
fi

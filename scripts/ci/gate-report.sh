#!/usr/bin/env bash
# Names the jobs of this CI run that failed, were cancelled or hit their time limit, in the job summary
# and as warnings, so an informational job (one the gate does not wait for) is not lost among the
# green ones. It reads the run's job list (actions: read, the workflow's GITHUB_TOKEN) once, after the
# gate has decided, and always exits 0: it changes no result. GATE_STATUS is the gate job's status so
# far. JOBS_FILE (tests) is a list of `name<TAB>status<TAB>conclusion` lines instead of the API.
set -euo pipefail

summary="${GITHUB_STEP_SUMMARY:-/dev/null}"

jobs_tsv() {
  if [ -n "${JOBS_FILE:-}" ]; then
    cat "$JOBS_FILE"
  else
    gh api --paginate "repos/${REPO:?}/actions/runs/${RUN_ID:?}/jobs?per_page=100&filter=latest" \
      --jq '.jobs[] | [.name, .status, (.conclusion // "")] | @tsv'
  fi
}

if ! tsv="$(jobs_tsv)"; then
  note="The run's jobs could not be read: failed or cancelled informational jobs are not named here."
  echo "::warning::$note"
  echo "$note" >> "$summary"
  exit 0
fi

# The gate jobs and the stable markers only repeat the other jobs' results.
tsv="$(awk -F'\t' '$1 !~ /^(CI gate|stable-markers)/' <<< "$tsv")"
bad="$(awk -F'\t' '
  $2 == "completed" && $3 != "success" && $3 != "skipped" && $3 != "neutral" {
    how = $3
    if (how == "failure") how = "failed"
    else if (how == "cancelled") how = "cancelled or stopped at its time limit"
    else if (how == "timed_out") how = "timed out"
    print "- `" $1 "`: " how
  }' <<< "$tsv")"
unfinished="$(awk -F'\t' '$1 != "" && $2 != "completed" { print "- `" $1 "`" }' <<< "$tsv")"

heading='Jobs that did not pass'
if [ "${GATE_STATUS:-}" = success ]; then heading='Informational jobs that did not pass'; fi
{
  if [ -n "$bad" ]; then
    printf '## %s\n\n%s\n\n' "$heading" "$bad"
  elif [ -n "$unfinished" ]; then
    printf 'No finished job of this run failed or was cancelled.\n\n'
  else
    printf 'No job of this run failed or was cancelled.\n\n'
  fi
  if [ -n "$unfinished" ]; then
    printf '### Not finished when the gate decided, so not judged\n\n%s\n' "$unfinished"
  fi
} >> "$summary"
if [ -n "$bad" ]; then
  while IFS= read -r line; do echo "::warning::${line#- }"; done <<< "$bad"
fi

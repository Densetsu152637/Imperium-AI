#!/usr/bin/env bash
# Tests failed-jobs.sh on a hand-made job list: which jobs it names, the OS it gives them, and that
# the aggregates and the job it runs in are left out. Needs jq; no network.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/failed-jobs.sh"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT
cat > "$dir/jobs.json" <<'JSON'
[
  {"name": "rust (ubuntu-22.04)", "conclusion": "success", "html_url": "u1", "labels": ["ubuntu-22.04"]},
  {"name": "rust (windows-latest)", "conclusion": "failure", "html_url": "u2", "labels": ["windows-latest"]},
  {"name": "limits (macos-latest)", "conclusion": "timed_out", "html_url": "u3", "labels": ["macos-latest"]},
  {"name": "deny", "conclusion": "failure", "html_url": "u4", "labels": ["ubuntu-latest"]},
  {"name": "web-e2e", "conclusion": "cancelled", "html_url": "u5", "labels": []},
  {"name": "python-cas (ubuntu-latest)", "conclusion": "skipped", "html_url": "u6", "labels": ["ubuntu-latest"]},
  {"name": "CI gate", "conclusion": "failure", "html_url": "u7", "labels": ["ubuntu-latest"]},
  {"name": "stable-markers", "conclusion": "failure", "html_url": "u8", "labels": ["ubuntu-latest"]}
]
JSON

run() { JOBS_FILE="$1" SHA=0123456789abcdef WORKFLOW=CI GITHUB_STEP_SUMMARY="$dir/summary.md" bash "$script"; }
check() {
  local what="$1" pattern="$2" text="$3"
  if ! grep -qF -- "$pattern" <<< "$text"; then
    echo "FAILED: $what: no '$pattern' in:" >&2
    echo "$text" >&2
    exit 1
  fi
  echo "ok: $what"
}
absent() {
  local what="$1" pattern="$2" text="$3"
  if grep -qF -- "$pattern" <<< "$text"; then
    echo "FAILED: $what: found '$pattern' in:" >&2
    echo "$text" >&2
    exit 1
  fi
  echo "ok: $what"
}

out="$(run "$dir/jobs.json")"
summary="$(cat "$dir/summary.md")"
check "the Windows failure is named with its OS" "| rust (windows-latest) | windows | failure | u2 |" "$summary"
check "a timeout on macOS" "| limits (macos-latest) | macos | timed_out | u3 |" "$summary"
check "a job with a Linux label" "| deny | linux | failure | u4 |" "$summary"
check "a cancelled job with no label" "| web-e2e | any | cancelled | u5 |" "$summary"
check "the heading names the commit" "### Failed jobs: CI on 012345678" "$summary"
absent "a passing job is not listed" "rust (ubuntu-22.04)" "$summary"
absent "a skipped job is not listed" "python-cas" "$summary"
absent "the gate is left out" "CI gate" "$summary"
absent "stable-markers is left out" "stable-markers" "$summary"
check "an annotation names job, OS and commit" "::error title=CI: rust (windows-latest) failed on windows::rust (windows-latest) (windows) failure on commit 012345678: u2" "$out"

# The job it runs in is left out.
printf '[{"name":"mine","conclusion":"failure","html_url":"x","labels":[]}]' > "$dir/self.json"
out="$(SELF=mine run "$dir/self.json")"
absent "its own job is left out" "mine" "$(cat "$dir/summary.md" | tail -3)"

# No failure: a line saying so, no annotation.
printf '[{"name":"rust","conclusion":"success","html_url":"x","labels":[]}]' > "$dir/ok.json"
out="$(run "$dir/ok.json")"
check "nothing failed" "No job failed." "$(tail -2 "$dir/summary.md")"
absent "no annotation without a failure" "::error" "$out"

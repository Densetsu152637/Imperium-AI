#!/usr/bin/env bash
# Decide, per OS family, whether CI passed for a commit: ci-os-verdict.sh < state.json
# state.json is {"run": {"status": ...} | null, "jobs": [{"name", "status", "conclusion"}, ...]}:
# the CI workflow run of the commit's push and its jobs (latest attempt), from the GitHub API.
# Prints one line per family: `<family> pass`, `<family> wait` or `<family> fail <reason>`.
#
# A job belongs to the family its name names: `windows` -> windows, `macos` -> macos, `ubuntu`
# or `linux` -> linux (ci.yml's matrix legs carry the runner in their names, for example
# `rust (windows-latest)`). A job that names no OS (docs, web, deny, ...) is shared: it counts for
# every family, so a commit that fails a platform-neutral check publishes nowhere. `CI gate` is
# left out: it fails whenever any job fails, which would make every family all-or-nothing.
# A family passes only when every one of its jobs and every shared job finished as success,
# skipped or neutral, and the run itself has finished (so no job is still to come). It fails as
# soon as one of them finished any other way (failure, cancelled, timed out, ...), and when the
# run finished with no job for it at all.
set -euo pipefail

jq -r '
  def family:
    (.name | ascii_downcase) as $n
    | if $n | test("windows") then "windows"
      elif $n | test("macos") then "macos"
      elif $n | test("ubuntu|linux") then "linux"
      else "shared" end;
  def ok: .conclusion == "success" or .conclusion == "skipped" or .conclusion == "neutral";
  . as $state
  | [$state.jobs[] | select(.name != "CI gate") | . + {family: family}] as $jobs
  | ["linux", "windows", "macos"][]
  | . as $os
  | [$jobs[] | select(.family == $os or .family == "shared")] as $mine
  | [$mine[] | select(.status == "completed" and (ok | not))] as $bad
  | if $state.run == null then "\($os) wait"
    elif ($bad | length) > 0 then
      "\($os) fail " + ([$bad[] | "\(.name)=\(.conclusion)"] | join(", "))
    elif $state.run.status != "completed" or any($mine[]; .status != "completed") then "\($os) wait"
    elif ($mine | length) == 0 then "\($os) fail no CI jobs ran for it"
    else "\($os) pass" end
'

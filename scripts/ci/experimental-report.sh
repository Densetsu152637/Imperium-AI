#!/usr/bin/env bash
# The Experimental run's per-OS status, last: a table of what CI, the build and the publish did for
# each OS on this commit, an error annotation naming the stage, OS and commit for each failure, and a
# failing exit when a build or publish FAILED (or was cancelled), so a release build that breaks after
# the merge turns the run red and says where. An OS that CI did not pass is not built: it is shown
# ("CI red, not built") but does not fail this run (CI's own run is the red one).
#   experimental-report.sh
# Env, per OS in LINUX WINDOWS MACOS: CI_<OS> (true, false or empty: CI's verdict for the OS),
#      BUILD_<OS> and PUBLISH_<OS> (the jobs' results: success, failure, cancelled, skipped or empty),
#      SHA, RUN_URL (this run), PAUSED_MACOS (true when macOS builds are paused), GITHUB_STEP_SUMMARY.
set -euo pipefail

summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
short="${SHA:-unknown}"
short="${short:0:9}"
url="${RUN_URL:-}"
failed=0

{
  echo "### Experimental build of $short"
  echo
  echo "| OS | CI | Build | Publish |"
  echo "| --- | --- | --- | --- |"
} >> "$summary"

for os in linux windows macos; do
  upper="$(tr '[:lower:]' '[:upper:]' <<< "$os")"
  ci_var="CI_$upper" build_var="BUILD_$upper" publish_var="PUBLISH_$upper"
  ci="${!ci_var:-}" build="${!build_var:-}" publish="${!publish_var:-}"
  if [ "$os" = macos ] && [ "${PAUSED_MACOS:-}" = true ]; then
    echo "| macos | paused | paused | paused |" >> "$summary"
    continue
  fi
  ci_text="passed"
  if [ "$ci" != true ]; then ci_text="red or undecided"; fi
  if [ "$ci" != true ]; then
    echo "| $os | $ci_text | not built | not published |" >> "$summary"
    echo "::warning title=Experimental: $os not built::CI did not pass for $os on $short, so it was not built or published ($url)"
    continue
  fi
  echo "| $os | $ci_text | ${build:-skipped} | ${publish:-skipped} |" >> "$summary"
  for stage in build publish; do
    result="${build}"
    if [ "$stage" = publish ]; then result="$publish"; fi
    case "$result" in
      failure | cancelled | timed_out)
        echo "::error title=Experimental $stage failed on $os::The $os $stage of $short ended $result: $url"
        failed=1
        ;;
    esac
  done
done

if [ "$failed" = 1 ]; then
  echo "A build or publish failed: see the table above and the failed job's log." >> "$summary"
  exit 1
fi

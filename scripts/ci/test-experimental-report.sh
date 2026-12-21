#!/usr/bin/env bash
# Tests experimental-report.sh: which build or publish results fail the run, which are shown only,
# and what the summary and annotations name. No network.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/experimental-report.sh"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT

# run <exit-code-wanted> <env assignments...>: prints the output, checks the exit code
run() {
  local want="$1" got=0
  shift
  : > "$dir/summary.md"
  env -i PATH="$PATH" GITHUB_STEP_SUMMARY="$dir/summary.md" SHA=0123456789abcdef RUN_URL=https://run "$@" \
    bash "$script" > "$dir/out.txt" 2>&1 || got=$?
  if [ "$got" != "$want" ]; then
    echo "FAILED: exit $got, expected $want, for: $*" >&2
    cat "$dir/out.txt" "$dir/summary.md" >&2
    exit 1
  fi
}
has() {
  if ! grep -qF -- "$2" "$1"; then
    echo "FAILED: no '$2' in $1:" >&2
    cat "$1" >&2
    exit 1
  fi
}
hasnot() {
  if grep -qF -- "$2" "$1"; then
    echo "FAILED: '$2' found in $1:" >&2
    cat "$1" >&2
    exit 1
  fi
}

run 0 CI_LINUX=true BUILD_LINUX=success PUBLISH_LINUX=success CI_WINDOWS=true BUILD_WINDOWS=success PUBLISH_WINDOWS=success PAUSED_MACOS=true
has "$dir/summary.md" "| linux | passed | success | success |"
has "$dir/summary.md" "| macos | paused | paused | paused |"
echo "ok: every OS built and published"

run 1 CI_LINUX=true BUILD_LINUX=success PUBLISH_LINUX=success CI_WINDOWS=true BUILD_WINDOWS=failure PUBLISH_WINDOWS=skipped PAUSED_MACOS=true
has "$dir/out.txt" "::error title=Experimental build failed on windows::The windows build of 012345678 ended failure: https://run"
hasnot "$dir/out.txt" "linux build failed"
echo "ok: a failed Windows build fails the run and names the OS and commit"

run 1 CI_LINUX=true BUILD_LINUX=success PUBLISH_LINUX=failure CI_WINDOWS=true BUILD_WINDOWS=success PUBLISH_WINDOWS=success PAUSED_MACOS=true
has "$dir/out.txt" "::error title=Experimental publish failed on linux"
echo "ok: a failed publish fails the run"

run 1 CI_LINUX=true BUILD_LINUX=cancelled PUBLISH_LINUX=skipped CI_WINDOWS=true BUILD_WINDOWS=success PUBLISH_WINDOWS=success PAUSED_MACOS=true
echo "ok: a cancelled build fails the run"

run 0 CI_LINUX=true BUILD_LINUX=success PUBLISH_LINUX=success CI_WINDOWS=false BUILD_WINDOWS=skipped PUBLISH_WINDOWS=skipped PAUSED_MACOS=true
has "$dir/summary.md" "| windows | red or undecided | not built | not published |"
has "$dir/out.txt" "::warning title=Experimental: windows not built"
echo "ok: an OS CI did not pass is shown, not failed"

run 1 CI_LINUX=true BUILD_LINUX=success PUBLISH_LINUX=success CI_WINDOWS=true BUILD_WINDOWS=success PUBLISH_WINDOWS=success CI_MACOS=true BUILD_MACOS=failure PUBLISH_MACOS=skipped
has "$dir/out.txt" "build failed on macos"
echo "ok: macOS is judged when it is not paused"

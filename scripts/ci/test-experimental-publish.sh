#!/usr/bin/env bash
# Tests the experimental pipeline's pure parts on fixtures (scripts/ci/fixtures/experimental):
# the per-OS bundle matrix, the per-OS CI verdict, the updater feed for an Apple silicon build,
# the merge of per-OS parts into one release's shared files, and which releases pruning keeps.
# Run by experimental.yml before anything publishes, and runnable locally (needs jq).
set -euo pipefail
cd "$(dirname "$0")/../.."

fixtures=scripts/ci/fixtures/experimental
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
failures=0

check() {
  local what="$1" want="$2" got="$3"
  if [ "$want" != "$got" ]; then
    printf 'FAIL %s\n  want: %s\n  got:  %s\n' "$what" "$want" "$got" >&2
    failures=$((failures + 1))
  fi
}

# --- build-matrix.sh --------------------------------------------------------------------------
ids() { GITHUB_OUTPUT=/dev/stdout bash scripts/ci/build-matrix.sh "$@" | sed 's/^matrix=//' | jq -r '[.include[].id] | join(" ")'; }
check "matrix: default is the release set" "linux-x64 linux-arm64 windows-x64 windows-arm64 macos-universal" "$(ids)"
check "matrix: all, universal" "linux-x64 linux-arm64 windows-x64 windows-arm64 macos-universal" "$(ids all universal)"
check "matrix: linux only" "linux-x64 linux-arm64" "$(ids linux)"
check "matrix: windows only" "windows-x64 windows-arm64" "$(ids windows arm64)"
check "matrix: macOS Apple silicon" "macos-arm64" "$(ids macos arm64)"
check "matrix: two OSes" "linux-x64 linux-arm64 macos-universal" "$(ids linux,macos)"
arm="$(GITHUB_OUTPUT=/dev/stdout bash scripts/ci/build-matrix.sh macos arm64 | sed 's/^matrix=//')"
check "matrix: macOS arm64 builds one target" "aarch64-apple-darwin aarch64-apple-darwin macos-latest app,dmg" \
  "$(jq -r '.include[0] | "\(.rust_targets) \(.tauri_target) \(.runner) \(.bundles)"' <<< "$arm")"
universal="$(GITHUB_OUTPUT=/dev/stdout bash scripts/ci/build-matrix.sh macos | sed 's/^matrix=//')"
check "matrix: macOS universal unchanged" "aarch64-apple-darwin,x86_64-apple-darwin universal-apple-darwin" \
  "$(jq -r '.include[0] | "\(.rust_targets) \(.tauri_target)"' <<< "$universal")"
if GITHUB_OUTPUT=/dev/null bash scripts/ci/build-matrix.sh freebsd > /dev/null 2>&1; then
  check "matrix: an unknown OS is refused" refused accepted
fi
if GITHUB_OUTPUT=/dev/null bash scripts/ci/build-matrix.sh macos intel > /dev/null 2>&1; then
  check "matrix: an unknown macOS target is refused" refused accepted
fi

# --- ci-os-verdict.sh -------------------------------------------------------------------------
# verdict <run-status> [job=status/conclusion ...]: the verdicts for the fixture jobs, overridden.
verdict() {
  local status="$1" jobs override name value
  shift
  jobs="$(cat "$fixtures/ci-jobs.json")"
  for override in "$@"; do
    name="${override%%=*}" value="${override#*=}"
    jobs="$(jq --arg n "$name" --arg s "${value%%/*}" --arg c "${value#*/}" '
      if any(.[]; .name == $n) then map(if .name == $n then .status = $s | .conclusion = (if $c == "" then null else $c end) else . end)
      else . + [{name: $n, status: $s, conclusion: (if $c == "" then null else $c end)}] end' <<< "$jobs")"
  done
  jq -n --arg s "$status" --argjson jobs "$jobs" '{run: {status: $s}, jobs: $jobs}' |
    bash scripts/ci/ci-os-verdict.sh | tr '\n' ';'
}
check "verdict: all green" "linux pass;windows pass;macos pass;" "$(verdict completed)"
check "verdict: a Windows leg failed" "linux pass;windows fail rust (windows-latest)=failure;macos pass;" \
  "$(verdict completed 'rust (windows-latest)=completed/failure')"
check "verdict: any Windows leg counts" "linux pass;windows fail limits (windows-latest)=cancelled;macos pass;" \
  "$(verdict completed 'limits (windows-latest)=completed/cancelled')"
check "verdict: a failed Linux arm leg" "linux fail script-worker (ubuntu-24.04-arm)=timed_out;windows pass;macos pass;" \
  "$(verdict completed 'script-worker (ubuntu-24.04-arm)=completed/timed_out')"
check "verdict: a shared check fails every OS" \
  "linux fail web=failure;windows fail web=failure;macos fail web=failure;" \
  "$(verdict completed 'web=completed/failure')"
check "verdict: the CI gate is not a leg" "linux pass;windows pass;macos pass;" \
  "$(verdict completed 'CI gate=completed/failure')"
check "verdict: skipped legs pass" "linux pass;windows pass;macos pass;" \
  "$(verdict completed 'rust (macos-latest)=completed/skipped' 'rust (windows-latest)=completed/neutral')"
check "verdict: still running waits" "linux pass;windows wait;macos pass;" \
  "$(verdict completed 'rust (windows-latest)=in_progress/')"
check "verdict: an unfinished run waits even when its jobs are done" "linux wait;windows wait;macos wait;" \
  "$(verdict in_progress)"
check "verdict: a failure is decided before the run finishes" "linux wait;windows wait;macos fail rust (macos-latest)=failure;" \
  "$(verdict in_progress 'rust (macos-latest)=completed/failure' 'rust (ubuntu-22.04)=queued/')"
check "verdict: no run yet waits" "linux wait;windows wait;macos wait;" \
  "$(jq -n '{run: null, jobs: []}' | bash scripts/ci/ci-os-verdict.sh | tr '\n' ';')"
check "verdict: a finished run with no jobs fails" \
  "linux fail no CI jobs ran for it;windows fail no CI jobs ran for it;macos fail no CI jobs ran for it;" \
  "$(jq -n '{run: {status: "completed"}, jobs: [{name: "CI gate", status: "completed", conclusion: "success"}]}' |
    bash scripts/ci/ci-os-verdict.sh | tr '\n' ';')"

# --- updater-manifest.sh ----------------------------------------------------------------------
# signed <dir> <file...>: installers with signatures.
signed() {
  local dir="$1" file
  shift
  mkdir -p "$dir"
  for file in "$@"; do
    echo "bytes of $file" > "$dir/$file"
    echo "signature of $file" > "$dir/$file.sig"
  done
}
v=0.2.120-experimental tag=v0.2.120-experimental
mkdir -p "$work/mac" && (
  cd "$work/mac"
  signed dist "Imperium_${v}_aarch64.app.tar.gz"
  GITHUB_REPOSITORY=owner/repo bash "$OLDPWD/scripts/ci/updater-manifest.sh" "$v" "$tag" dist/feed-macos.json > /dev/null
)
check "feed: Apple silicon build serves darwin-aarch64 only" "darwin-aarch64" \
  "$(jq -r '.platforms | keys | join(" ")' "$work/mac/dist/feed-macos.json")"
check "feed: darwin-aarch64 points at the arm64 archive" \
  "https://github.com/owner/repo/releases/download/$tag/Imperium_${v}_aarch64.app.tar.gz" \
  "$(jq -r '.platforms["darwin-aarch64"].url' "$work/mac/dist/feed-macos.json")"
check "feed: the signature has no trailing newline" "signature of Imperium_${v}_aarch64.app.tar.gz" \
  "$(jq -r '.platforms["darwin-aarch64"].signature' "$work/mac/dist/feed-macos.json")"
mkdir -p "$work/universal" && (
  cd "$work/universal"
  signed dist "Imperium_0.3.0_universal.app.tar.gz"
  GITHUB_REPOSITORY=owner/repo bash "$OLDPWD/scripts/ci/updater-manifest.sh" 0.3.0 v0.3.0 > /dev/null
)
check "feed: a universal build still serves both Macs" "darwin-aarch64 darwin-x86_64" \
  "$(jq -r '.platforms | keys | join(" ")' "$work/universal/dist/latest.json")"

# --- experimental-merge.sh --------------------------------------------------------------------
feed() { # feed <os> <pub_date> <platform...>
  local os="$1" date="$2" platforms='{}' p
  shift 2
  for p in "$@"; do
    platforms="$(jq --arg p "$p" '.[$p] = {url: "https://example/\($p)", signature: "sig-\($p)"}' <<< "$platforms")"
  done
  jq -n --arg d "$date" --argjson p "$platforms" \
    '{version: "0.2.120-experimental", notes: "Imperium v0.2.120-experimental", pub_date: $d, platforms: $p}'
}
parts="$work/parts"
mkdir -p "$parts"
feed linux 2026-12-15T10:00:00Z linux-x86_64 linux-aarch64 > "$parts/feed-linux.json"
printf '%s  %s\n' aaa Imperium_amd64.AppImage bbb feed-linux.json > "$parts/SHA256SUMS-linux"
bash scripts/ci/experimental-merge.sh "$parts" abc123
check "merge: one OS gives its own platforms" "linux-aarch64 linux-x86_64" \
  "$(jq -r '.platforms | keys | join(" ")' "$parts/out/latest.json")"
check "merge: notes name the OSes present" "Platforms in this release: Linux (x64, arm64)." \
  "$(grep '^Platforms' "$parts/out/notes.md")"
grep -q 'Apple silicon only' "$parts/out/notes.md" || check "merge: notes state the macOS limit" present missing

feed macos 2026-12-15T11:00:00Z darwin-aarch64 > "$parts/feed-macos.json"
printf '%s  %s\n' ccc Imperium_aarch64.app.tar.gz > "$parts/SHA256SUMS-macos"
bash scripts/ci/experimental-merge.sh "$parts" abc123
first="$(cat "$parts/out/latest.json")"
check "merge: a later OS adds its platforms, and no Intel Mac entry" "darwin-aarch64 linux-aarch64 linux-x86_64" \
  "$(jq -r '.platforms | keys | join(" ")' <<< "$first")"
check "merge: the feed keeps the updater's format" "notes platforms pub_date version" \
  "$(jq -r 'keys | join(" ")' <<< "$first")"
check "merge: pub_date is the latest part's" "2026-12-15T11:00:00Z" "$(jq -r .pub_date <<< "$first")"
check "merge: SHA256SUMS covers every part" "Imperium_aarch64.app.tar.gz Imperium_amd64.AppImage feed-linux.json" \
  "$(awk '{print $2}' "$parts/out/SHA256SUMS" | tr '\n' ' ' | sed 's/ $//')"
check "merge: notes list OSes in a fixed order" "Platforms in this release: Linux (x64, arm64), macOS (Apple silicon)." \
  "$(grep '^Platforms' "$parts/out/notes.md")"
bash scripts/ci/experimental-merge.sh "$parts" abc123
check "merge: the same parts give the same bytes" "$first" "$(cat "$parts/out/latest.json")"

jq '.version = "0.2.121-experimental"' "$parts/feed-macos.json" > "$work/other.json" && mv "$work/other.json" "$parts/feed-macos.json"
if bash scripts/ci/experimental-merge.sh "$parts" abc123 2> /dev/null; then
  check "merge: parts of two versions are refused" refused accepted
fi

unsigned="$work/unsigned"
mkdir -p "$unsigned"
printf '%s  %s\n' ddd Imperium_x64-setup.exe > "$unsigned/SHA256SUMS-windows"
bash scripts/ci/experimental-merge.sh "$unsigned" abc123
check "merge: no signed parts, no feed" "absent" "$([ -e "$unsigned/out/latest.json" ] && echo present || echo absent)"

# --- experimental-prune-plan.sh ---------------------------------------------------------------
plan="$(bash scripts/ci/experimental-prune-plan.sh v0.2.120-experimental < "$fixtures/releases.json" | tr '\n' ';')"
# v0.2.120 holds Linux only, so v0.2.119 (Windows) and the pre-split v0.2.118 (macOS) stay;
# v0.2.117 and the old -experimental.3 name go, and so does the leftover draft of v0.2.119.
# The draft of v0.2.300 may be a release being created and is left alone; main and runtime-pack
# releases are never touched.
check "prune: keeps each OS's newest build" \
  "release v0.2.117-experimental;release v0.1.4-experimental.3;draft 901;" "$plan"
all="$(jq '[.[] | if .tag_name == "v0.2.120-experimental" then .assets += ["SHA256SUMS-windows", "SHA256SUMS-macos"] else . end]' \
  "$fixtures/releases.json" | bash scripts/ci/experimental-prune-plan.sh v0.2.120-experimental | tr '\n' ';')"
check "prune: a complete newest release replaces the rest" \
  "release v0.2.119-experimental;release v0.2.118-experimental;release v0.2.117-experimental;release v0.1.4-experimental.3;draft 901;" \
  "$all"

if [ "$failures" -gt 0 ]; then
  echo "$failures experimental pipeline test(s) failed" >&2
  exit 1
fi
echo "experimental pipeline tests passed"

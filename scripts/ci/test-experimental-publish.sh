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

# --- workflow shape ----------------------------------------------------------------------------
experimental=.github/workflows/experimental.yml
job() { awk -v j="  $1:" '$0 == j { f = 1; next } f && /^  [a-z#]/ { f = 0 } f' "$experimental"; }
check "no workflow-wide group holds a system back" "0" "$(grep -c '^concurrency:' "$experimental" || true)"
for os in linux windows macos; do
  check "$os: built on its own verdict only" "    needs: [prepare, verdict-$os]" "$(job "build-$os" | grep '^    needs:' || true)"
  check "$os: publishes one commit at a time" "      group: experimental-publish-$os" \
    "$(job "publish-$os" | grep 'group:' || true)"
  check "$os: its marker on its own verdict" "    needs: [prepare, verdict-$os]" "$(job "marker-$os" | grep '^    needs:' || true)"
  check "$os: its marker never waits" "0" "$(job "marker-$os" | grep -c 'ci-os-status' || true)"
  check "$os: its verdict waits for no other" "    needs: prepare" "$(job "verdict-$os" | grep '^    needs:' || true)"
done
# The release pull request (and a pull request into main) runs every suite, whatever it changed.
for output in code web python_cas presence server remote_proto; do
  check "ci.yml: a release pull request runs $output" "yes" \
    "$(grep -Eq "^      $output: .*steps.train.outputs.full == 'true' \|\| github.base_ref == 'main'" \
      .github/workflows/ci.yml && echo yes || echo no)"
done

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
  jq -n --arg s "$status" --argjson jobs "$jobs" --argjson e "${EXPECTED:-null}" \
    '{run: {status: $s}, jobs: $jobs} + (if $e == null then {} else {expected: $e} end)' |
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
check "verdict: a skipped or neutral leg is not passed" \
  "linux pass;windows fail rust (windows-latest)=neutral;macos fail rust (macos-latest)=skipped;" \
  "$(verdict completed 'rust (macos-latest)=completed/skipped' 'rust (windows-latest)=completed/neutral')"
check "verdict: a skipped suite, unexpanded, fails every OS (a draft run)" \
  "linux fail rust=skipped;windows fail rust=skipped;macos fail rust=skipped;" \
  "$(verdict completed 'rust=completed/skipped')"
check "verdict: a system with no job of its own is not passed" \
  "linux fail no job of its own succeeded;windows pass;macos fail no job of its own succeeded;" \
  "$(jq -n '{run: {status: "completed"}, jobs: [
    {name: "web", status: "completed", conclusion: "success"},
    {name: "rust (windows-latest)", status: "completed", conclusion: "success"}]}' |
    bash scripts/ci/ci-os-verdict.sh | tr '\n' ';')"
check "verdict: an expected job missing from a finished run fails" \
  "linux fail missing web;windows fail missing web;macos fail missing web;" \
  "$(jq -n '{run: {status: "completed"}, expected: ["detect", "web"], jobs: [
    {name: "detect", status: "completed", conclusion: "success"}]}' |
    bash scripts/ci/ci-os-verdict.sh | tr '\n' ';')"
check "verdict: still running waits" "linux pass;windows wait;macos pass;" \
  "$(verdict completed 'rust (windows-latest)=in_progress/')"
check "verdict: an unfinished run waits even when its jobs are done" "linux wait;windows wait;macos wait;" \
  "$(verdict in_progress)"
check "verdict: a failure is decided before the run finishes" "linux wait;windows wait;macos fail rust (macos-latest)=failure;" \
  "$(verdict in_progress 'rust (macos-latest)=completed/failure' 'rust (ubuntu-22.04)=queued/')"
check "verdict: no run yet waits" "linux wait;windows wait;macos wait;" \
  "$(jq -n '{run: null, jobs: []}' | bash scripts/ci/ci-os-verdict.sh | tr '\n' ';')"
check "verdict: a finished run with no jobs fails" \
  "linux fail no job of its own succeeded;windows fail no job of its own succeeded;macos fail no job of its own succeeded;" \
  "$(jq -n '{run: {status: "completed"}, jobs: [{name: "CI gate", status: "completed", conclusion: "success"}]}' |
    bash scripts/ci/ci-os-verdict.sh | tr '\n' ';')"
check "verdict: stable-markers and every CI gate are not legs" "linux pass;windows pass;macos pass;" \
  "$(verdict completed 'stable-markers=completed/failure' 'CI gate (experimental)=completed/failure')"

# With ci.yml's job list, an OS is decided once its own and the shared jobs are done, while
# another OS's legs still run.
expected_json="$(jq -R . "$fixtures/ci-expected.txt" | jq -s .)"
check "verdict: an OS passes before the run ends once every job exists" "linux pass;windows pass;macos wait;" \
  "$(EXPECTED="$expected_json" verdict in_progress 'rust (macos-latest)=in_progress/')"
check "verdict: another OS still fails early" "linux pass;windows fail limits (windows-latest)=failure;macos wait;" \
  "$(EXPECTED="$expected_json" verdict in_progress 'rust (macos-latest)=queued/' 'limits (windows-latest)=completed/failure')"
check "verdict: a shared job still running holds every OS" "linux wait;windows wait;macos wait;" \
  "$(EXPECTED="$expected_json" verdict in_progress 'deny=in_progress/')"
missing="$(jq '. + ["harnesses"]' <<< "$expected_json")"
check "verdict: a job not created yet holds every OS until the run ends" "linux wait;windows wait;macos wait;" \
  "$(EXPECTED="$missing" verdict in_progress)"
check "verdict: a finished run that lacks an expected job fails" "linux fail missing harnesses;windows fail missing harnesses;macos fail missing harnesses;" \
  "$(EXPECTED="$missing" verdict completed)"
check "verdict: detect done but its dependants not yet created waits" "linux wait;windows wait;macos wait;" \
  "$(jq -n --argjson e "$expected_json" '{run: {status: "in_progress"}, expected: $e,
      jobs: [{name: "detect", status: "completed", conclusion: "success"}]}' |
    bash scripts/ci/ci-os-verdict.sh | tr '\n' ';')"

check "verdict: an empty job list allows no early pass" "linux wait;windows wait;macos wait;" \
  "$(EXPECTED='[]' verdict in_progress)"
no_detect="$(jq '[.[] | select(. != "detect")]' <<< "$expected_json")"
check "verdict: a job list without detect allows no early pass" "linux wait;windows wait;macos wait;" \
  "$(EXPECTED="$no_detect" verdict in_progress)"

# The early pass holds only while no CI job other than the aggregates needs a job besides
# `detect` (or `detect` and the fast-fail `lint` job, which itself needs only detect: a job behind it
# exists only once lint has finished, so "every expected job exists" still means nothing is left to
# come), including the jobs of a called workflow (presence-e2e.yml).
# needs_beyond_detect <workflow...>: jobs that need more than `detect`, except the aggregates the
# verdict leaves out (the `CI gate*` jobs, keys gate and gate-any-os, and stable-markers*).
needs_beyond_detect() {
  awk '
    /^jobs:/ { in_jobs = 1; next }
    in_jobs && /^  [A-Za-z0-9_-]+:[[:space:]]*$/ { key = $1; sub(/:$/, "", key) }
    in_jobs && /^    needs:/ && $0 !~ /needs:[[:space:]]*detect[[:space:]]*$/ && $0 !~ /needs:[[:space:]]*\[detect, lint\][[:space:]]*$/ && key != "gate" && key != "gate-any-os" && key !~ /^stable-markers/ {
      print FILENAME ": " key
    }
  ' "$@"
}
check "early pass: only the aggregates are exempt (late and gateway-x are reported)" \
  "$fixtures/graph.yml: late;$fixtures/graph.yml: gateway-x;" \
  "$(needs_beyond_detect "$fixtures/graph.yml" | tr '\n' ';')"
graph="$(needs_beyond_detect .github/workflows/ci.yml .github/workflows/presence-e2e.yml)"
check "early pass: no CI job needs more than detect" "" "$graph"

# Each system is decided while another still waits: a macOS leg running, or queued with no runner.
for state in in_progress/ queued/; do
  check "verdict: macOS $state holds up neither other system" "linux pass;windows pass;macos wait;" \
    "$(EXPECTED="$expected_json" verdict in_progress "rust (macos-latest)=$state")"
done
check "verdict: a red Windows leaves Linux" "linux pass;windows fail rust (windows-latest)=failure;macos wait;" \
  "$(EXPECTED="$expected_json" verdict in_progress 'rust (windows-latest)=completed/failure' 'rust (macos-latest)=queued/')"

# --- ci-expected-jobs.sh ----------------------------------------------------------------------
check "expected jobs: names or keys, top-level jobs only" \
  'detect;rust;server image (${{ matrix.arch }});CI gate;' \
  "$(bash scripts/ci/ci-expected-jobs.sh "$fixtures/workflow.yml" | tr '\n' ';')"
real="$(bash scripts/ci/ci-expected-jobs.sh | tr '\n' ';')"
case "$real" in
  "detect;"*"CI gate\${{"*) ;;
  *) check "expected jobs: ci.yml starts with detect and has the gate" "detect;...;CI gate\${{..." "$real" ;;
esac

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
# v0.2.117 and the old -experimental.3 name go, and so does the leftover draft of v0.2.119. Of the
# kept version's drafts, the one older than the stale limit goes and the young one (its job may
# still be uploading) stays. The
# stale draft of v0.2.116 is older than the kept version (a creator that stopped) and goes, the young
# one stays (an older commit may still be publishing it, two commits shortly after each other); the draft of
# v0.2.300 may be a release being created and is left alone. Main, runtime-pack and tags only
# resembling experimental ones (v0.2.x-experimental-odd) are never touched.
check "prune: keeps each OS's newest build" \
  "release v0.2.117-experimental;release v0.1.4-experimental.3;draft 901;draft 904;draft 902;" "$plan"
all="$(jq '[.[] | if .tag_name == "v0.2.120-experimental" then .assets += ["SHA256SUMS-windows", "SHA256SUMS-macos"] else . end]' \
  "$fixtures/releases.json" | bash scripts/ci/experimental-prune-plan.sh v0.2.120-experimental | tr '\n' ';')"
check "prune: a complete newest release replaces the rest" \
  "release v0.2.119-experimental;release v0.2.118-experimental;release v0.2.117-experimental;release v0.1.4-experimental.3;draft 901;draft 904;draft 902;" \
  "$all"

# --- publish-experimental.sh, against a fake GitHub (fixtures/experimental/fake-gh.sh) ----------
v=0.2.130-experimental tag=v0.2.130-experimental sha=0123456789abcdef
root="$(pwd)"
# dist <dir> <os>: a signed bundle set for one OS.
dist() {
  case "$2" in
    linux) signed "$1/dist" "Imperium_${v}_amd64.AppImage"; echo cli > "$1/dist/imperium-linux-x64.tar.gz" ;;
    windows) signed "$1/dist" "Imperium_${v}_x64-setup.exe"; echo cli > "$1/dist/imperium-windows-x64.tar.gz" ;;
    macos) signed "$1/dist" "Imperium_${v}_aarch64.app.tar.gz"; echo cli > "$1/dist/imperium-macos-arm64.tar.gz" ;;
  esac
}
# publish <scenario> <os>: run the publisher for one OS in its own directory.
publish() {
  local dir="$work/$1/$2"
  mkdir -p "$dir"
  [ -d "$dir/dist" ] || dist "$dir" "$2"
  (cd "$dir" && GITHUB_REPOSITORY=owner/repo GITHUB_STEP_SUMMARY=/dev/null FAKE_GH="$work/$1/gh" \
    EXPERIMENTAL_GH_LIB="$root/$fixtures/fake-gh.sh" EXPERIMENTAL_POLL_SECONDS=0.1 \
    EXPERIMENTAL_TAKEOVER_POLLS=3 EXPERIMENTAL_WAIT_POLLS=300 \
    bash "$root/scripts/ci/publish-experimental.sh" "$v" "$sha" "$2") > "$work/$1/$2.log" 2>&1
}
# state <scenario>: the published release's id, assets, feed platforms and remaining drafts.
published_id() { cat "$work/$1/gh/pub/$tag/id"; }
assets() { ls "$work/$1/gh/rel/$(published_id "$1")/assets" | tr '\n' ' '; }
feed() { jq -r '.platforms | keys | join(" ")' "$work/$1/gh/rel/$(published_id "$1")/assets/latest.json"; }
drafts_left() { grep -lx 1 "$work/$1"/gh/rel/*/draft 2> /dev/null | wc -l | tr -d ' '; }
# uploads_ordered <scenario>: every OS's parts were uploaded into the published release after all
# of its bundles (no feed names an installer before it is there).
uploads_ordered() {
  awk -v id="$(published_id "$1")" '
    $1 == "upload" && $2 == id {
      n = $3; os = ""
      if (n ~ /AppImage|linux/) os = "linux"; else if (n ~ /setup|windows/) os = "windows"
      else if (n ~ /app[.]tar|macos/) os = "macos"
      if (n ~ /^(feed-|SHA256SUMS-)/) { part[os] = NR } else if (os != "") { if (NR > last[os]) last[os] = NR }
    }
    END { for (o in part) if (last[o] > part[o]) { print "late bundle for " o; bad = 1 } exit bad }
  ' "$work/$1/gh/log"
}
mkdir -p "$work/race/gh" "$work/conflict/gh" "$work/own/gh" "$work/stale/gh" "$work/orphan/gh" "$work/other/gh"

# Three OSes at once: one creates, the others wait and add; nobody fails.
publish race linux & p1=$!
publish race windows & p2=$!
publish race macos & p3=$!
for pair in "$p1 linux" "$p2 windows" "$p3 macos"; do
  read -r p os <<< "$pair"
  wait "$p" || check "publish race: every OS succeeds" success "$os failed: $(tail -n 3 "$work/race/$os.log")"
done
check "publish race: one tag, one published release" "1 1" \
  "$(grep -c '^ref ' "$work/race/gh/log") $(grep -c '^publish ' "$work/race/gh/log")"
check "publish race: the feed has every OS" "darwin-aarch64 linux-x86_64 windows-x86_64" "$(feed race)"
check "publish race: every part is in the release" "6" \
  "$(assets race | tr ' ' '\n' | grep -cE '^(feed|SHA256SUMS)-')"
check "publish race: no draft is left" "0" "$(drafts_left race)"
uploads_ordered race > /dev/null || check "publish race: parts after bundles" ordered "$(uploads_ordered race)"
grep -q 'Platforms in this release: Linux (x64, arm64), Windows (x64, arm64), macOS (Apple silicon).' \
  "$work/race/gh/rel/$(published_id race)/body" || check "publish race: notes list every OS" listed missing

# The tag's creator finds another release published first: it joins instead of failing.
touch "$work/conflict/gh/conflict-once"
publish conflict linux || check "publish conflict: the creator joins" success "failed: $(tail -3 "$work/conflict/linux.log")"
check "publish conflict: its draft is deleted" "0" "$(drafts_left conflict)"
check "publish conflict: its bundles are in the published release" "linux-x86_64" "$(feed conflict)"
uploads_ordered conflict > /dev/null || check "publish conflict: parts after bundles" ordered "$(uploads_ordered conflict)"

# A rerun finds its own OS's draft from a stopped attempt and finishes it.
(
  FAKE_GH="$work/own/gh"
  source "$fixtures/fake-gh.sh"
  xgh_ref_create "$tag" "$sha"
  fake_release "$tag" 1 60 "notes <!-- publisher: linux -->" > "$work/own/draft-id"
)
publish own linux || check "publish own draft: rerun succeeds" success "failed: $(tail -3 "$work/own/linux.log")"
check "publish own draft: that draft is published" "$(cat "$work/own/draft-id")" "$(published_id own)"
check "publish own draft: with its bundles" "linux-x86_64" "$(feed own)"

# Only another OS's draft, older than the stale limit: taken over.
(
  FAKE_GH="$work/stale/gh"
  source "$fixtures/fake-gh.sh"
  xgh_ref_create "$tag" "$sha"
  fake_release "$tag" 1 4000 "notes <!-- publisher: windows -->" > /dev/null
)
publish stale linux || check "publish stale draft: takes over" success "failed: $(tail -3 "$work/stale/linux.log")"
check "publish stale draft: released with this OS" "linux-x86_64" "$(feed stale)"

# The tag with no release and no draft (its creator stopped at once): taken over after a while.
(FAKE_GH="$work/orphan/gh" && source "$fixtures/fake-gh.sh" && xgh_ref_create "$tag" "$sha")
publish orphan windows || check "publish orphan tag: takes over" success "failed: $(tail -3 "$work/orphan/windows.log")"
check "publish orphan tag: released with this OS" "windows-x86_64" "$(feed orphan)"

# A tag of the version that points at another commit: refused.
(FAKE_GH="$work/other/gh" && source "$fixtures/fake-gh.sh" && xgh_ref_create "$tag" fedcba9876543210)
if publish other linux; then check "publish other commit: refused" refused published; fi

# One upload fails every retry: the job fails, nothing is published, and no feed part is written.
mkdir -p "$work/failing/gh" "$work/failing/linux"
dist "$work/failing/linux" linux
# The first file in the order the publisher uploads them, so a loop that carries on after a
# failure would show.
first="$(cd "$work/failing/linux" && files=(dist/*) && basename "${files[0]}")"
echo "$first" > "$work/failing/gh/fail-upload"
if EXPERIMENTAL_RETRY_SECONDS=0 publish failing linux; then
  check "publish failing upload: the job fails" failed succeeded
fi
check "publish failing upload: nothing is published" "absent" \
  "$([ -e "$work/failing/gh/pub/$tag" ] && echo present || echo absent)"
check "publish failing upload: no feed or checksum part is uploaded" "0" \
  "$(grep -cE '^upload [0-9]+ (feed|SHA256SUMS)' "$work/failing/gh/log" || true)"
check "publish failing upload: no file after the failed one is uploaded" "0" \
  "$(grep -c '^upload ' "$work/failing/gh/log" || true)"

# The merge drops a feed entry whose installer is not uploaded.
gone="$work/gone"
mkdir -p "$gone"
cp "$parts/feed-linux.json" "$gone/"
jq '.version = "0.2.120-experimental"' "$parts/feed-macos.json" > "$gone/feed-macos.json"
printf '%s\n' linux-x86_64 linux-aarch64 > "$gone/assets"
bash scripts/ci/experimental-merge.sh "$gone" abc123 "$gone/assets"
check "merge: entries whose installer is missing are dropped" "linux-aarch64 linux-x86_64" \
  "$(jq -r '.platforms | keys | join(" ")' "$gone/out/latest.json")"

if [ "$failures" -gt 0 ]; then
  echo "$failures experimental pipeline test(s) failed" >&2
  exit 1
fi
echo "experimental pipeline tests passed"

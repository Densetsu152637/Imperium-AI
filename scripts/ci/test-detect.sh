#!/usr/bin/env bash
# Tests detect.sh's change detection for the presence end-to-end test on a scratch repository:
# renaming a watched file away, editing one, and an unreadable base must run it; an unrelated edit
# must not. Run by ci.yml's detect job, and runnable locally.
set -euo pipefail

detect="$(cd "$(dirname "$0")" && pwd)/detect.sh"
repo="$(mktemp -d)"
stub="$(mktemp -d)"
trap 'rm -rf "$repo" "$stub"' EXIT

# A stand-in for gh, for base-green.sh: STUB_BASE says how the merge base's CI went. Green unless a
# test says otherwise.
cat > "$stub/gh" <<'STUB'
#!/usr/bin/env bash
if [ "${STUB_BASE:-green}" = api-error ]; then exit 1; fi
case "$*" in
  *"/compare/"*) echo 1111111111111111111111111111111111111111 ;;
  *"/check-runs"*)
    case "${STUB_BASE:-green}" in
      green | status-failed) printf 'rust	completed	success
web	completed	skipped
CI gate	completed	success
' ;;
      red) printf 'rust	completed	failure
CI gate	completed	failure
' ;;
      other-red) printf 'build	completed	cancelled
CI gate	completed	success
' ;;
      pending) printf 'rust	in_progress	null
CI gate	queued	null
' ;;
      nogate) printf 'docs	completed	success
' ;;
      none) ;;
    esac
    ;;
  *"/status"*)
    if [ "${STUB_BASE:-green}" = status-failed ]; then echo "1 failure"; else echo "0 pending"; fi
    ;;
  *) exit 1 ;;
esac
STUB
chmod +x "$stub/gh"
export GH="$stub/gh" GITHUB_REPOSITORY=owner/repo
export BASE_SHA=2222222222222222222222222222222222222222 HEAD_SHA=3333333333333333333333333333333333333333

cd "$repo"
git init -q
git config user.email ci@example.invalid
git config user.name ci
git config core.autocrlf false
mkdir -p crates/imperium-core/src/app_identity docs
printf 'pub fn check() {}\n' > crates/imperium-core/src/app_identity/mod.rs
printf '# notes\n' > docs/notes.md
git add -A
git commit -qm base
base="$(git rev-parse HEAD)"

presence() {
  local out
  out="$(mktemp)"
  DIFF_BASE="$1" GITHUB_OUTPUT="$out" bash "$detect"
  sed -n 's/^presence=//p' "$out"
  rm -f "$out"
}

expect() {
  local what="$1" want="$2" got="$3"
  if [ "$got" != "$want" ]; then
    echo "FAILED: $what: got $got, expected $want" >&2
    exit 1
  fi
  echo "ok: $what: $got"
}

printf 'more\n' >> docs/notes.md
git commit -qam unrelated
expect "an unrelated edit" false "$(presence "$base")"

git mv crates/imperium-core/src/app_identity/mod.rs crates/imperium-core/src/moved.rs
git commit -qm rename
expect "a rename of a watched file out of the watched paths" true "$(presence "$(git rev-parse HEAD~1)")"

printf 'pub fn other() {}\n' >> crates/imperium-core/src/moved.rs
git commit -qam edit
printf 'x\n' > Cargo.lock
git add Cargo.lock
git commit -qm lock
expect "an edit of a watched file" true "$(presence "$(git rev-parse HEAD~1)")"
expect "an unreadable base" true "$(presence deadbeefdeadbeefdeadbeefdeadbeefdeadbeef)"
expect "no base" true "$(presence "")"

# The sidecar outputs: each job runs only when its own sidecar exists.
output() {
  local out
  out="$(mktemp)"
  DIFF_BASE="" GITHUB_OUTPUT="$out" bash "$detect"
  sed -n "s/^$1=//p" "$out"
  rm -f "$out"
}
expect "no CAS sidecar" false "$(output python_cas)"
mkdir -p sidecars/cas
printf '[project]\n' > sidecars/cas/pyproject.toml
expect "the CAS sidecar" true "$(output python_cas)"
expect "the media job ignores the CAS sidecar" false "$(output python)"
mkdir -p sidecars/media
printf '[project]\n' > sidecars/media/pyproject.toml
expect "the media sidecar" true "$(output python)"

# The code output: a pull request or merge group whose every changed path is documentation skips
# the build and test jobs; anything else, a push, or a diff that cannot be read runs them.
code() {
  local out
  out="$(mktemp)"
  EVENT_NAME="$2" DIFF_BASE="$1" GITHUB_OUTPUT="$out" bash "$detect"
  sed -n 's/^code=//p' "$out"
  rm -f "$out"
}
# changes "what" want event path... : commit the paths on top of the current head, then check.
changes() {
  local what="$1" want="$2" event="$3" before
  shift 3
  before="$(git rev-parse HEAD)"
  for path in "$@"; do
    mkdir -p "$(dirname "$path")"
    printf 'x%s\n' "$RANDOM" >> "$path"
  done
  git add -A
  git commit -qm "$what"
  expect "$what" "$want" "$(code "$before" "$event")"
}
git add -A
git commit -qm sidecars
changes "docs and markdown only" false pull_request docs/a.md docs/guides/b.md README.md
changes "root markdown and a nested docs markdown" false pull_request CONTRIBUTING.md docs/guides/deep/c.md
changes "a licence and an issue template" false pull_request LICENSE LICENSE-MIT .github/ISSUE_TEMPLATE/bug.yml
changes "a non-markdown file under docs" false pull_request docs/diagram.svg
changes "docs only in a merge group" false merge_group docs/a.md
changes "docs only on a push" true push docs/a.md
changes "docs and a source file" true pull_request docs/a.md crates/imperium-core/src/lib.rs
changes "a workflow" true pull_request .github/workflows/ci.yml
changes "a script" true pull_request scripts/ci/detect.sh
changes "a harness" true pull_request harnesses/x/harness.toml
changes "policy markdown, compiled into a crate" true pull_request policy/x/personalities/a.md
changes "prompt markdown a test reads" true pull_request crates/imperium-protocol/schemas/prompts/plan.md
changes "a crate readme" true pull_request crates/imperium-core/README.md
changes "a non-ASCII path git quotes" true pull_request "docs/café.md"
changes "a workflow notes file is not an issue template" true pull_request .github/workflows/notes.txt
changes "a text file at the top" true pull_request notes.txt
changes "a root AGENTS.md, read as project notes" true pull_request AGENTS.md
changes "a root CLAUDE.md, read as project notes" true pull_request CLAUDE.md
# A docs-only change skips only when the commit it branched from passed CI.
for base_ci in red other-red pending nogate none status-failed api-error; do
  STUB_BASE="$base_ci" changes "docs only on a base whose CI is $base_ci" true pull_request docs/a.md
done
STUB_BASE=green changes "docs only on a green base" false pull_request docs/a.md
BASE_SHA="" changes "docs only with no base commit for the API" true pull_request docs/a.md
GITHUB_REPOSITORY="" changes "docs only with no repository for the API" true pull_request docs/a.md
expect "docs only with an unreadable base" true "$(code deadbeefdeadbeefdeadbeefdeadbeefdeadbeef pull_request)"
expect "docs only with no base" true "$(code "" pull_request)"
expect "an empty diff" true "$(code "$(git rev-parse HEAD)" pull_request)"

# A .rs renamed to .md, and a deletion: the old path is listed (no rename detection), so each is code.
mkdir -p crates/imperium-core/src
printf 'fn main() {}
' > crates/imperium-core/src/lib.rs
printf 'fn gone() {}
' > crates/imperium-core/src/gone.rs
git add -A
git commit -qm sources
before="$(git rev-parse HEAD)"
git mv crates/imperium-core/src/lib.rs docs/lib.md
git commit -qm "rs to md"
expect "a .rs renamed to .md" true "$(code "$before" pull_request)"
before="$(git rev-parse HEAD)"
git rm -q crates/imperium-core/src/gone.rs
git commit -qm delete
expect "a deleted source file" true "$(code "$before" pull_request)"
before="$(git rev-parse HEAD)"
git rm -q docs/a.md
git commit -qm "delete doc"
expect "a deleted doc" false "$(code "$before" pull_request)"

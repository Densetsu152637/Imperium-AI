#!/usr/bin/env bash
# Tests experimental-prepare.sh on a scratch repository: the version, the commit and which commits
# count as documentation only (nothing to build). Needs jq and git; no network.
set -euo pipefail

script="$(cd "$(dirname "$0")" && pwd)/experimental-prepare.sh"
repo="$(mktemp -d)"
trap 'rm -rf "$repo"' EXIT
cd "$repo"
git init -q -b experimental
git config user.email t@example.com
git config user.name t
mkdir -p apps/desktop/src-tauri docs/guides crates/core
printf '{"version":"0.3.1"}\n' > apps/desktop/src-tauri/tauri.conf.json
printf 'a\n' > docs/a.md
printf 'fn main() {}\n' > crates/core/lib.rs
git add -A
git commit -qm base

prepare() { # prepare <event> [run number]: the output lines
  local out
  out="$(mktemp)"
  GITHUB_OUTPUT="$out" GITHUB_REF_NAME=experimental GITHUB_EVENT_NAME="$1" GITHUB_RUN_NUMBER="${2:-7}" \
    GITHUB_STEP_SUMMARY=/dev/null bash "$script"
  cat "$out"
  rm -f "$out"
}
expect() {
  local what="$1" want="$2" got="$3"
  if [ "$want" != "$got" ]; then
    echo "FAILED: $what: got '$got', expected '$want'" >&2
    exit 1
  fi
  echo "ok: $what"
}

expect "a code commit builds, with the run number in the version" \
  "version=0.3.7-experimental docs_only=false" \
  "$(prepare workflow_run | sed -n 's/^\(version\|docs_only\)=/\1=/p' | sort -r | tr '\n' ' ' | sed 's/ $//')"
expect "the commit is the checked-out one" "$(git rev-parse HEAD)" "$(prepare workflow_run | sed -n 's/^sha=//p')"

printf 'b\n' >> docs/a.md
printf 'new\n' > docs/guides/b.md
git add -A
git commit -qm "docs"
expect "a docs-only commit skips the build" "true" "$(prepare workflow_run | sed -n 's/^docs_only=//p')"
expect "a manual run builds a docs-only commit" "false" "$(prepare workflow_dispatch | sed -n 's/^docs_only=//p')"

printf 'x\n' >> crates/core/lib.rs
printf 'c\n' >> docs/a.md
git add -A
git commit -qm "code and docs"
expect "docs with code builds" "false" "$(prepare workflow_run | sed -n 's/^docs_only=//p')"

git rm -q docs/guides/b.md
git commit -qm "delete a doc"
expect "a deleted doc builds" "false" "$(prepare workflow_run | sed -n 's/^docs_only=//p')"

printf 'notes\n' > docs/notes.txt
git add -A
git commit -qm "a non-Markdown file under docs"
expect "a non-Markdown file under docs builds" "false" "$(prepare workflow_run | sed -n 's/^docs_only=//p')"

git checkout -q -b side
printf 'd\n' >> docs/a.md
git commit -qam "side docs"
git checkout -q experimental
printf 'e\n' >> crates/core/lib.rs
git commit -qam "main code"
git merge -q --no-ff side -m merge
expect "a merge commit builds" "false" "$(prepare workflow_run | sed -n 's/^docs_only=//p')"

if GITHUB_OUTPUT=/dev/null GITHUB_REF_NAME=main GITHUB_RUN_NUMBER=1 bash "$script" > /dev/null 2>&1; then
  echo "FAILED: a build from another branch was accepted" >&2
  exit 1
fi
echo "ok: another branch is refused"

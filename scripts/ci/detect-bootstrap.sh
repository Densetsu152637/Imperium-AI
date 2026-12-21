#!/usr/bin/env bash
# The detect step of ci.yml. On a push (or a manual run) it is detect.sh beside it. On a pull
# request or merge group the change's own detect.sh reports what exists and whether the presence
# test applies (so a change that adds a part, or widens the presence paths, gets its own answer),
# run without BASE_SHA so it always says code=true. Then the base commit's detect.sh and
# base-green.sh (`git show BASE_SHA:...`) decide code, docs_only and base_green, and only those
# three lines are appended: GitHub Actions keeps the last value of a repeated output, so a change
# cannot rewrite its own classification. A change to detect.sh itself is not documentation under
# the base's rules, so it keeps code=true. When the base commit cannot be read, has no
# base-green.sh (it predates the fast path), its detect.sh fails or gives no clear answer, the
# appended lines are code=true, docs_only=false and base_green=false: the full checks.
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
out="${GITHUB_OUTPUT:-/dev/stdout}"

case "${EVENT_NAME:-}" in
  pull_request | merge_group) ;;
  *) exec bash "$here/detect.sh" ;;
esac

# What exists and the presence answer, from the change's own script (code=true, no API call).
BASE_SHA='' GITHUB_STEP_SUMMARY='' bash "$here/detect.sh" || exit 1

full() {
  echo "detect-bootstrap: $1, so the full checks run" >&2
  printf 'code=true\ndocs_only=false\nbase_green=false\n' >> "$out"
  exit 0
}

base="${BASE_SHA:-}"
[[ "$base" =~ ^[0-9a-f]{40}$ ]] || full "no base commit"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT
if ! git cat-file -e "$base^{commit}" 2>/dev/null &&
  ! git fetch -q --no-tags --depth=1 origin "$base" 2>/dev/null; then
  full "the base commit $base cannot be read"
fi
git show "$base:scripts/ci/detect.sh" > "$dir/detect.sh" 2>/dev/null || full "the base commit has no detect.sh"
git show "$base:scripts/ci/base-green.sh" > "$dir/base-green.sh" 2>/dev/null ||
  full "the base commit has no base-green.sh (it predates the documentation fast path)"
GITHUB_OUTPUT="$dir/out" bash "$dir/detect.sh" || full "the base commit's detect.sh failed"

lines=''
for key in code docs_only base_green; do
  value="$(sed -n "s/^$key=//p" "$dir/out" | tail -n 1)"
  case "$value" in
    true | false) lines+="$key=$value"$'\n' ;;
    *) full "the base commit's detect.sh gave no $key" ;;
  esac
done
printf '%s' "$lines" >> "$out"
echo "detect-bootstrap: classified by the base commit's detect.sh: $(tr '\n' ' ' <<< "$lines")" >&2

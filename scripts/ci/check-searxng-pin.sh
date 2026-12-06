#!/usr/bin/env bash
# The SearXNG pin must agree with its lock: runtimes/searxng.env names a 40-hex commit and the
# server versions, runtimes/searxng/requirements.lock pins those servers and every package with
# hashes, and a change to the commit comes with a change to the lock. (That the lock covers every
# requirement of the pinned commit is checked by the searxng-live lock job, which reads the
# commit's requirements.txt.) Run from the repository root; DIFF_BASE is the pull request's base
# commit, empty to skip the change-control check (when set, an unfetchable base fails).
set -euo pipefail

# shellcheck source=/dev/null
source runtimes/searxng.env
lock=runtimes/searxng/requirements.lock

fail() {
  echo "SearXNG pin: $*" >&2
  exit 1
}

[[ "${SEARXNG_COMMIT:-}" =~ ^[0-9a-f]{40}$ ]] || fail "SEARXNG_COMMIT is not a 40-hex commit"
[[ "${SEARXNG_PYTHON:-}" =~ ^3\.[0-9]+$ ]] || fail "SEARXNG_PYTHON is not a minor version"
[ -f "$lock" ] || fail "$lock is missing"
[ -f runtimes/searxng/imperium_searxng.py ] || fail "the launcher is missing"

grep -qE "^granian==${GRANIAN_VERSION//./\.} " "$lock" || fail "the lock does not pin granian==$GRANIAN_VERSION"
grep -qE "^waitress==${WAITRESS_VERSION//./\.} " "$lock" || fail "the lock does not pin waitress==$WAITRESS_VERSION"

# Every package is an exact pin with at least one hash.
awk '
  /^[A-Za-z0-9._-]+==/ { if (name != "" && hashes == 0) { print name; bad = 1 } name = $1; hashes = 0; next }
  /--hash=sha256:/ { hashes++ }
  /^[^ #]/ && !/^[A-Za-z0-9._-]+==/ { print "unpinned line: " $0; bad = 1 }
  END { if (name != "" && hashes == 0) { print name; bad = 1 } exit bad }
' "$lock" || fail "a lock entry has no hash or an unpinned line (above)"

base="${DIFF_BASE:-}"
if [ -n "$base" ] && [ "$base" != 0000000000000000000000000000000000000000 ]; then
  # A base that cannot be fetched fails the check: it never skips the change-control test.
  git cat-file -e "$base^{commit}" 2>/dev/null || git fetch -q --no-tags --depth=1 origin "$base" 2>/dev/null ||
    fail "cannot fetch the base commit $base to check the change"
  if git diff "$base" HEAD -- runtimes/searxng.env | grep -qE '^[+-]SEARXNG_COMMIT='; then
    git diff --quiet "$base" HEAD -- "$lock" && fail "SEARXNG_COMMIT changed without a change to $lock"
  fi
fi
echo "SearXNG pin: ok"

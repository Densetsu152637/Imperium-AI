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
[[ "${SEARXNG_ARCHIVE_SHA256:-}" =~ ^[0-9a-f]{64}$ ]] || fail "SEARXNG_ARCHIVE_SHA256 is not a SHA-256"
[[ "${UV_VERSION:-}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "UV_VERSION is not a version"
for target in x86_64_pc_windows_msvc aarch64_pc_windows_msvc x86_64_apple_darwin aarch64_apple_darwin x86_64_unknown_linux_gnu aarch64_unknown_linux_gnu; do
  var="UV_SHA256_$target"
  [[ "${!var:-}" =~ ^[0-9a-f]{64}$ ]] || fail "$var is not a SHA-256"
done
[ -f "$lock" ] || fail "$lock is missing"
for list in engines.txt engines-extra.txt engines-refused.txt; do
  [ -s "runtimes/searxng/$list" ] || fail "runtimes/searxng/$list is missing or empty"
done
# The engines on by default are never a refused (challenge-solving) one.
refused="$(grep -v '^#' runtimes/searxng/engines-refused.txt | sort)"
on="$(cat runtimes/searxng/engines.txt runtimes/searxng/engines-extra.txt | grep -v '^#' | sort)"
[ -z "$(comm -12 <(printf '%s\n' "$refused") <(printf '%s\n' "$on"))" ] || fail "an engine is both on by default and refused"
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
    # A new commit must be an ancestor of upstream master as it is now. Asked of GitHub here (needs
    # GH_TOKEN), never read from seen.txt, which a pull request could edit.
    bash scripts/searxng-pin.sh ancestry "$SEARXNG_COMMIT" || fail "SEARXNG_COMMIT is not an ancestor of upstream master"
  fi
fi
echo "SearXNG pin: ok"

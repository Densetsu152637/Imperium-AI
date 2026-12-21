#!/usr/bin/env bash
# Tests scripts/searxng-pin.sh on recorded GitHub API answers, offline: a commit that is not an
# ancestor of upstream master is refused; a commit with an old author date that reached master two
# days ago is refused, whatever its dates say; a security fix skips only the wait; a direct push is
# aged from when the script first saw it; engines.txt and engines-refused.txt come out of a small
# fixture tree; and the review section carries the diff stat and the four path groups. Run by
# ci.yml's deny job, and runnable from the repository root.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
pin="$here/../searxng-pin.sh"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
PY="$(command -v python3 || command -v python)"

export SEARXNG_PIN_API_DIR="$work/api"
export SEARXNG_SEEN_FILE="$work/seen.txt"
# The pretend "now": 2027-01-15T08:00:00Z.
export SEARXNG_PIN_NOW=1800000000
mkdir -p "$SEARXNG_PIN_API_DIR"

commit="1111111111111111111111111111111111111111"
other="2222222222222222222222222222222222222222"

fixture_name() { printf '%s' "$1" | tr '/?=&:.' '_____'; }
record() { printf '%s' "$2" > "$SEARXNG_PIN_API_DIR/$(fixture_name "$1").json"; }
days_ago() { "$PY" -c "import datetime,sys;print((datetime.datetime.fromtimestamp($SEARXNG_PIN_NOW - int(sys.argv[1])*86400, datetime.timezone.utc)).strftime('%Y-%m-%dT%H:%M:%SZ'))" "$1"; }

passes() {
  local label="$1"
  shift
  if ! bash "$pin" "$@" >"$work/out" 2>"$work/err"; then
    echo "FAIL: $label should pass:" >&2
    cat "$work/err" >&2
    exit 1
  fi
  echo "ok: $label"
}

fails() {
  local label="$1" want="$2"
  shift 2
  if bash "$pin" "$@" >"$work/out" 2>"$work/err"; then
    echo "FAIL: $label should fail" >&2
    exit 1
  fi
  if ! grep -q -- "$want" "$work/err"; then
    echo "FAIL: $label failed, but not with '$want':" >&2
    cat "$work/err" >&2
    exit 1
  fi
  echo "ok: $label"
}

compare_path() { echo "repos/searxng/searxng/compare/$1...master.json"; }
pulls_path() { echo "repos/searxng/searxng/commits/$1/pulls.json"; }

# An ancestor of master, merged five days ago through a pull request. Its commit says it was
# authored in 2020; that date is never read.
record "repos/searxng/searxng/compare/$commit...master" '{"status":"ahead","behind_by":0,"ahead_by":40,"commits":[{"commit":{"author":{"date":"2020-01-01T00:00:00Z"}}}]}'
record "repos/searxng/searxng/commits/$commit/pulls" "[{\"base\":{\"ref\":\"master\"},\"merged_at\":\"$(days_ago 5)\"}]"
passes "an ancestor merged five days ago" check "$commit"

record "repos/searxng/searxng/compare/$other...master" '{"status":"diverged","behind_by":3,"ahead_by":9}'
record "repos/searxng/searxng/commits/$other/pulls" "[{\"base\":{\"ref\":\"master\"},\"merged_at\":\"$(days_ago 9)\"}]"
fails "a commit that is not an ancestor of master" "not an ancestor" check "$other"

# Old author date, but it reached master two days ago.
young="3333333333333333333333333333333333333333"
record "repos/searxng/searxng/compare/$young...master" '{"status":"ahead","behind_by":0,"commits":[{"commit":{"author":{"date":"2019-06-01T00:00:00Z"},"committer":{"date":"2019-06-01T00:00:00Z"}}}]}'
record "repos/searxng/searxng/commits/$young/pulls" "[{\"base\":{\"ref\":\"master\"},\"merged_at\":\"$(days_ago 2)\"}]"
fails "an old author date merged two days ago" "wait until it is 3 days old" check "$young"
passes "the same commit as a security fix (skips only the wait)" check "$young" --security

# A pull request merged somewhere other than master does not count: this is a direct push.
direct="4444444444444444444444444444444444444444"
record "repos/searxng/searxng/compare/$direct...master" '{"status":"identical","behind_by":0}'
record "repos/searxng/searxng/commits/$direct/pulls" "[{\"base\":{\"ref\":\"feature\"},\"merged_at\":\"$(days_ago 30)\"}]"
rm -f "$SEARXNG_SEEN_FILE"
fails "a direct push seen for the first time" "wait until it is 3 days old" check "$direct"
grep -q "^$direct " "$SEARXNG_SEEN_FILE" || { echo "FAIL: the first sighting was not recorded" >&2; exit 1; }
echo "$direct $((SEARXNG_PIN_NOW - 4 * 86400))" > "$SEARXNG_SEEN_FILE"
passes "a direct push first seen four days ago" check "$direct"

# Engines, from a small tree: general and on by default is kept; disabled, inactive, another
# category and a module that handles a challenge page are not.
src="$work/src"
mkdir -p "$src/searx/engines" "$work/lists"
cat > "$src/searx/settings.yml" <<'EOF'
engines:
  - name: duckduckgo
    engine: duckduckgo
  - name: wikipedia
    engine: wikipedia
  - name: google
    engine: google
    disabled: true
  - name: bing
    engine: bing
    disabled: true
  - name: brave
    engine: brave
    disabled: true
  - name: sleeping
    engine: sleeping
    inactive: true
  - name: pictures
    engine: pictures
  - name: walled
    engine: walled
  - name: tools
    engine: tools
EOF
echo "categories = ['general', 'web']" > "$src/searx/engines/duckduckgo.py"
echo "categories = ['general']" > "$src/searx/engines/wikipedia.py"
: > "$src/searx/engines/google.py"
: > "$src/searx/engines/bing.py"
: > "$src/searx/engines/brave.py"
: > "$src/searx/engines/sleeping.py"
echo "categories = ['images']" > "$src/searx/engines/pictures.py"
printf '%s\n' "categories = ['general']" "from searx.utils import solve_anubis" > "$src/searx/engines/walled.py"
echo "categories = ['general']" > "$src/searx/engines/tools.py"
printf '%s\n' google bing brave > "$work/lists/engines-extra.txt"
echo tools > "$work/lists/engines-excluded.txt"
if "$PY" -c 'import yaml' 2>/dev/null; then
  bash "$pin" engines "$src" "$work/lists" >/dev/null
  expect_kept="$(printf '%s\n' duckduckgo wikipedia)"
  [ "$(grep -v '^#' "$work/lists/engines.txt")" = "$expect_kept" ] || { echo "FAIL: engines.txt is not duckduckgo and wikipedia:" >&2; cat "$work/lists/engines.txt" >&2; exit 1; }
  [ "$(grep -v '^#' "$work/lists/engines-refused.txt")" = "walled" ] || { echo "FAIL: engines-refused.txt is not walled:" >&2; cat "$work/lists/engines-refused.txt" >&2; exit 1; }
  echo "ok: engines.txt and engines-refused.txt from a fixture tree"
  # An extra that the pin renames is not dropped silently.
  printf '%s\n' google missingengine > "$work/lists/engines-extra.txt"
  if bash "$pin" engines "$src" "$work/lists" >/dev/null 2>"$work/err"; then
    echo "FAIL: a missing extra engine should fail" >&2
    exit 1
  fi
  grep -q "a reviewer decides" "$work/err" || { echo "FAIL: wrong message for a missing extra engine" >&2; exit 1; }
  echo "ok: a missing extra engine fails for the reviewer"
else
  echo "skip: engines (PyYAML is not installed)"
fi

# The review section: the diff stat, the four path groups, and the checklist.
old="5555555555555555555555555555555555555555"
new="6666666666666666666666666666666666666666"
record "repos/searxng/searxng/compare/$old...$new" '{"total_commits":7,"files":[{"filename":"searx/network/client.py","additions":10,"deletions":2},{"filename":"README.rst","additions":1,"deletions":1}]}'
cat > "$SEARXNG_PIN_API_DIR/$(fixture_name "repos/searxng/searxng/compare/$old...$new").diff" <<'EOF'
diff --git a/README.rst b/README.rst
--- a/README.rst
+++ b/README.rst
@@ -1 +1 @@
-docs old
+docs new
diff --git a/searx/network/client.py b/searx/network/client.py
--- a/searx/network/client.py
+++ b/searx/network/client.py
@@ -1 +1 @@
-proxy old
+proxy new
diff --git a/searx/webapp.py b/searx/webapp.py
--- a/searx/webapp.py
+++ b/searx/webapp.py
@@ -1 +1 @@
-route old
+route new
diff --git a/requirements.txt b/requirements.txt
--- a/requirements.txt
+++ b/requirements.txt
@@ -1 +1 @@
-flask==1
+flask==2
EOF
bash "$pin" review "$old" "$new" >"$work/review.md"
for needle in "7 commits, 2 files changed" "searx/network/client.py | +10 -2" "Full diff: searx/network/" "Full diff: searx/webapp.py" "Full diff: the kept engines' modules" "Full diff: requirements.txt" "+proxy new" "+route new" "+flask==2" "No new routes reachable through the launcher's gate" "No dependency added without a wheel"; do
  grep -qF -- "$needle" "$work/review.md" || { echo "FAIL: the review section lacks '$needle'" >&2; cat "$work/review.md" >&2; exit 1; }
done
if grep -qF -- "+docs new" "$work/review.md"; then
  echo "FAIL: the review section shows a diff outside the four path groups" >&2
  exit 1
fi
echo "ok: the review section has the stat, the four groups and the checklist"
echo "searxng-pin tests: ok"

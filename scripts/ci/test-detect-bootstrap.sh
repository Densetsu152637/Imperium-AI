#!/usr/bin/env bash
# Tests detect-bootstrap.sh on a scratch repository with stand-in detect.sh scripts: the change's
# own script decides what exists and the presence answer, the base commit's decides code,
# docs_only and base_green, and a base that cannot give that answer means the full checks. Run by
# ci.yml's detect job, and runnable locally.
set -euo pipefail

bootstrap="$(cd "$(dirname "$0")" && pwd)/detect-bootstrap.sh"
repo="$(mktemp -d)"
trap 'rm -rf "$repo"' EXIT
cd "$repo"
git init -q
git config user.email ci@example.invalid
git config user.name ci
git config core.autocrlf false
mkdir -p scripts/ci

# detect_stub file outputs...: a stand-in detect.sh that writes the given outputs, and records
# the BASE_SHA it was given.
detect_stub() {
  local file="$1" line
  shift
  {
    echo '#!/usr/bin/env bash'
    echo 'out="${GITHUB_OUTPUT:-/dev/stdout}"'
    echo 'echo "seen_base_sha=${BASE_SHA:-}" >> "$out"'
    for line in "$@"; do echo "echo '$line' >> \"\$out\""; done
  } > "$file"
}

# The base commit: a detect.sh that says docs only on a green base, and no presence change.
detect_stub scripts/ci/detect.sh presence=false rust=true code=false docs_only=true base_green=true
printf '#!/usr/bin/env bash\necho true\n' > scripts/ci/base-green.sh
git add -A
git commit -qm base
base="$(git rev-parse HEAD)"
# A base commit that predates the fast path: no base-green.sh.
git rm -q scripts/ci/base-green.sh
git commit -qm "no base-green"
old_base="$(git rev-parse HEAD)"
# A base commit whose detect.sh fails, and one whose detect.sh gives no base_green.
detect_stub scripts/ci/detect.sh presence=false code=false docs_only=true
printf '#!/usr/bin/env bash\necho true\n' > scripts/ci/base-green.sh
git add -A
git commit -qm "no base_green output"
partial_base="$(git rev-parse HEAD)"
printf '#!/usr/bin/env bash\nexit 1\n' > scripts/ci/detect.sh
git commit -qam "failing detect"
failing_base="$(git rev-parse HEAD)"

# The change: its own detect.sh widens the presence paths and adds a part (web), and would call
# itself code=false if it were trusted.
detect_stub scripts/ci/detect.sh presence=true rust=true web=true code=false docs_only=true base_green=true
cp "$bootstrap" scripts/ci/detect-bootstrap.sh
git add -A
git commit -qm change

# run event base: the outputs, last value per key as GitHub Actions reads them.
run() {
  local out
  out="$(mktemp)"
  EVENT_NAME="$1" BASE_SHA="$2" GITHUB_OUTPUT="$out" bash scripts/ci/detect-bootstrap.sh 2>/dev/null
  awk -F= '{ value[$1] = substr($0, length($1) + 2) } END { for (k in value) print k "=" value[k] }' "$out" | sort
  rm -f "$out"
}
expect() {
  local what="$1" key="$2" want="$3" outputs="$4" got
  got="$(sed -n "s/^$key=//p" <<< "$outputs")"
  if [ "$got" != "$want" ]; then
    echo "FAILED: $what: $key=$got, expected $want" >&2
    exit 1
  fi
  echo "ok: $what: $key=$got"
}

o="$(run pull_request "$base")"
expect "the change's own presence answer, wider than the base's" presence true "$o"
expect "a part only the change adds" web true "$o"
expect "the change's own run gets no base commit" seen_base_sha "" "$o"
expect "the base decides code" code false "$o"
expect "the base decides docs_only" docs_only true "$o"
expect "the base decides base_green" base_green true "$o"

# The base and the change disagree the other way: the base says presence, the change does not.
detect_stub scripts/ci/detect.sh presence=true code=false docs_only=true base_green=true
git commit -qam "base with presence"
presence_base="$(git rev-parse HEAD)"
detect_stub scripts/ci/detect.sh presence=false rust=true code=true docs_only=false base_green=false
git commit -qam "change without presence"
o="$(run pull_request "$presence_base")"
expect "the change says no presence where the base did" presence false "$o"
expect "the base still decides code" code false "$o"

o="$(run merge_group "$base")"
expect "a merge group is classified by the base too" code false "$o"

for case in "old_base:no base-green.sh" "partial_base:no base_green output" \
  "failing_base:a failing base detect.sh" "bad:an unreadable base" "empty:no base commit"; do
  name="${case%%:*}" what="${case#*:}"
  case "$name" in
    old_base) sha="$old_base" ;;
    partial_base) sha="$partial_base" ;;
    failing_base) sha="$failing_base" ;;
    bad) sha=deadbeefdeadbeefdeadbeefdeadbeefdeadbeef ;;
    empty) sha="" ;;
  esac
  o="$(run pull_request "$sha")"
  expect "$what" code true "$o"
  expect "$what" docs_only false "$o"
  expect "$what" base_green false "$o"
  expect "$what, the change's parts still reported" rust true "$o"
done

# A push runs the change's own detect.sh with its own inputs.
o="$(run push "$base")"
expect "a push uses the change's own detect.sh" seen_base_sha "$base" "$o"

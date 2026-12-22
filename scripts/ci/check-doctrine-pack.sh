#!/usr/bin/env bash
# The bundled Doctrine pack in policy/imperium-doctrine is exactly the commit its PINNED file names.
#
#   scripts/ci/check-doctrine-pack.sh <Imperium-Doctrine checkout> [root]
#
# The expected snapshot is made by scripts/pin-doctrine.sh in a scratch repository, so what belongs
# in the pack is decided there only. Every file but PINNED must have the same content and mode, and
# none may be missing or added. A tools lock file in the snapshot (tools.lock* or tools-lock*) is
# read as `sha256sum` lines, "<sha256>  <path from the lock's folder>"; every listed file must
# match, and a lock in any other form fails.
#
# The root defaults to the current folder. Exit 0: exact; 1: a difference; 2: usage.
set -euo pipefail

if [ "$#" -lt 1 ] || [ "$#" -gt 2 ]; then
  echo "usage: $0 <Imperium-Doctrine checkout> [root]" >&2
  exit 2
fi
source_dir=$(cd "$1" && pwd)
root=$(cd "${2:-.}" && pwd)
dir=policy/imperium-doctrine

fail() {
  echo "check-doctrine-pack: $*" >&2
  exit 1
}

commit=
IFS= read -r commit < "$root/$dir/PINNED" || true
[[ $commit =~ ^[0-9a-f]{40}$ ]] || fail "$dir/PINNED does not start with a commit id"
git -C "$source_dir" rev-parse --verify --quiet "$commit^{commit}" > /dev/null ||
  fail "the Doctrine checkout does not hold the pinned commit $commit"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
expected=$work/repo
mkdir -p "$expected/scripts" "$expected/policy"
git init -q "$expected"
git -C "$expected" config core.autocrlf false
cp "$root/scripts/pin-doctrine.sh" "$expected/scripts/"
if [ -f "$root/.gitattributes" ]; then
  cp "$root/.gitattributes" "$expected/"
fi
bash "$expected/scripts/pin-doctrine.sh" "$source_dir" "$commit" > /dev/null
# Forced: a file the snapshot's own ignore rules name is still part of the snapshot.
git -C "$expected" add --force --all -- "$dir"

# "<mode> <object> <stage><tab><path>" for every file of the pack but PINNED.
listing() {
  git -C "$1" -c core.quotepath=true ls-files -s -- "$dir" |
    awk -F'\t' -v pinned="$dir/PINNED" '$2 != pinned'
}
listing "$expected" > "$work/want"
listing "$root" > "$work/have"
[ -s "$work/want" ] || fail "the snapshot of $commit is empty"

{
  awk -F'\t' '
    FILENAME == ARGV[1] { want[$2] = $1; next }
    { have[$2] = $1 }
    END {
      for (p in want) {
        if (!(p in have)) print "missing: " p
        else if (want[p] != have[p]) print "differs: " p
      }
      for (p in have) if (!(p in want)) print "added: " p
    }' "$work/want" "$work/have"
  # The files on disk, which are what a build bundles, against the index compared above.
  git -C "$root" diff --name-only -- "$dir" | awk -v pinned="$dir/PINNED" '$0 != pinned { print "differs: " $0 }'
  git -C "$root" ls-files --others -- "$dir" | awk '{ print "added: " $0 }'
} > "$work/problems"
if [ -s "$work/problems" ]; then
  LC_ALL=C sort -u "$work/problems" >&2
  fail "$dir is not the snapshot of $commit; re-pin it with scripts/pin-doctrine.sh"
fi

find "$expected/$dir" \( -iname 'tools.lock*' -o -iname 'tools-lock*' \) > "$work/locks"
line_form='^([0-9a-f]{64}) [ *](.+)$'
while IFS= read -r lock; do
  name=${lock#"$expected/"}
  [ -f "$lock" ] && [ ! -L "$lock" ] || fail "$name is not a regular file"
  base=$(dirname "$name")
  entries=0
  while IFS= read -r line || [ -n "$line" ]; do
    case $line in '' | '#'*) continue ;; esac
    [[ $line =~ $line_form ]] || fail "$name has a line that is not '<sha256>  <path>'"
    sum=${BASH_REMATCH[1]}
    path=${BASH_REMATCH[2]}
    case "/$path/" in *'/../'* | '//'*) fail "$name lists a path outside its folder: $path" ;; esac
    file=$root/$base/$path
    [ -f "$file" ] && [ ! -L "$file" ] || fail "$name lists a file that is not there: $path"
    actual=$(sha256sum < "$file")
    [ "${actual%% *}" = "$sum" ] || fail "$name: SHA-256 does not match: $path"
    entries=$((entries + 1))
  done < "$lock"
  [ "$entries" -gt 0 ] || fail "$name lists no file"
done < "$work/locks"

echo "check-doctrine-pack: $dir is the snapshot of $commit"

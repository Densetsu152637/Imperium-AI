#!/usr/bin/env bash
# Verifies the reference lookup pack builders.
#
# Default (no network): validates packs/lookup.lock and runs the builder tests, which build each
# pack twice from a tiny fixture in the real upstream format, compare the hashes, refuse a
# tampered or unpinned artifact and query the built packs.
#
# --real (a scheduled job, or a change to packs/lookup.lock): also downloads every pinned
# upstream artifact over HTTPS, refuses a download whose SHA-256 differs from its pin, builds
# each real pack twice, requires the two builds to be byte-identical, prints each pack's size and
# row count, and checks that lookups find the expected entries.
#
# --pack <name> (repeatable) limits the real run to those packs.
#
# Usage: lookup-packs-verify.sh [--real] [--pack <name>]...
set -euo pipefail

cd "$(dirname "$0")/../.."

real=0
packs=()
while [ "$#" -gt 0 ]; do
  case "$1" in
    --real) real=1 ;;
    --pack)
      [ "$#" -ge 2 ] || { echo "--pack needs a name" >&2; exit 2; }
      packs+=("$2")
      shift
      ;;
    *) echo "usage: $0 [--real] [--pack <name>]..." >&2; exit 2 ;;
  esac
  shift
done

lock=packs/lookup.lock
tool=(cargo run -q --release --locked -p imperium-lookup-packs --)

"${tool[@]}" check-lock "$lock"
cargo test --locked -p imperium-lookup-packs

if [ "$real" = 0 ]; then
  exit 0
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/in" "$work/out1" "$work/out2"
commit="$(git rev-parse HEAD)"

list_args=("$lock")
for name in "${packs[@]+"${packs[@]}"}"; do
  list_args+=(--pack "$name")
done

# pack<TAB>file<TAB>url<TAB>size. The listing is captured first, so a failing `list` stops the
# script (a process substitution would hide its status), and an empty one is an error.
listing="$("${tool[@]}" list "${list_args[@]}")"
[ -n "$listing" ] || { echo "the lock lists no upstream artifact to fetch" >&2; exit 1; }

# curl stops a download larger than the pinned size; the builder checks the size again, then the
# SHA-256 pinned in the lock file.
while IFS=$'\t' read -r pack file url size; do
  echo "fetching $file for $pack"
  curl --fail --silent --show-error --location --proto '=https' --tlsv1.2 \
    --retry 3 --max-filesize "$size" --output "$work/in/$file" "$url"
done <<<"$listing"

# What each real pack must answer: a query and a fragment of the passage id it must return first.
expect() {
  case "$1" in
    wordnet) echo "bank|wordnet:3.1:bank#0" ;;
    rust-std) printf '%s\n' "Vec::push|:Vec%3A%3Apush#0" "str::split|:str%3A%3Asplit#0" ;;
    python-docs) echo "os.path.join|:os.path.join#0" ;;
    wiktionary-en) echo "ephemeral|wiktionary-en:" ;;
    mdn) echo "Array.prototype.push|:Array.prototype.push#0" ;;
  esac
}

while IFS=$'\t' read -r pack _ _ _; do
  built=()
  for run in 1 2; do
    out="$work/out$run"
    "${tool[@]}" build "$pack" --lock "$lock" --input-dir "$work/in" --out "$out" \
      --builder-commit "$commit" >"$work/build$run.json"
    built+=("$out/$pack")
  done
  a="$(find "${built[0]}" -name pack.db)"
  b="$(find "${built[1]}" -name pack.db)"
  cmp "$a" "$b" || { echo "$pack: two builds differ" >&2; exit 1; }
  echo "$pack: reproducible; $(cat "$work/build1.json")"
  while IFS='|' read -r query fragment; do
    [ -n "$query" ] || continue
    first="$("${tool[@]}" probe "$a" "$query" | head -n 1)"
    case "$first" in
      *"$fragment"*) echo "$pack: '$query' -> $first" ;;
      *) echo "$pack: '$query' returned '$first', expected $fragment" >&2; exit 1 ;;
    esac
  done < <(expect "$pack")
done <<<"$(printf '%s\n' "$listing" | sort -t $'\t' -u -k1,1)"

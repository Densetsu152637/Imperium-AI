#!/usr/bin/env bash
# Tests check-ratio-pin.sh on copies of this repository's pin files: the real ones pass, and a
# `branch`, a `[patch]`, a Cargo tag other than the release, a lock from another commit and a
# RATIO_REV that is not the release's commit each fail. Offline (RATIO_TAG_COMMIT stands for the
# release's commit). Run by ci.yml's deny job, and runnable locally from the repository root.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
check="$here/check-ratio-pin.sh"
source_root="$(cd "$here/../.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

rev="$(tr -d '[:space:]' <"$source_root/harnesses/RATIO_REV")"
other="0000000000000000000000000000000000000001"

# A tree with the files the check reads.
fresh() {
  rm -rf "$work/t"
  mkdir -p "$work/t/harnesses/driver" "$work/t/crates/imperium-engine"
  cp "$source_root/Cargo.toml" "$source_root/Cargo.lock" "$work/t/"
  cp "$source_root/harnesses/RATIO_REV" "$work/t/harnesses/"
  cp "$source_root/harnesses/driver/Cargo.toml" "$work/t/harnesses/driver/"
  cp "$source_root/crates/imperium-engine/Cargo.toml" "$work/t/crates/imperium-engine/"
}

passes() {
  if ! RATIO_TAG_COMMIT="${2:-$rev}" bash "$check" "$work/t" >/dev/null 2>"$work/err"; then
    echo "FAIL: $1 should pass:" >&2
    cat "$work/err" >&2
    exit 1
  fi
  echo "ok: $1"
}

fails() {
  if RATIO_TAG_COMMIT="${2:-$rev}" bash "$check" "$work/t" >/dev/null 2>"$work/err"; then
    echo "FAIL: $1 should fail" >&2
    exit 1
  fi
  echo "ok: $1 fails: $(cat "$work/err")"
}

engine="$work/t/crates/imperium-engine/Cargo.toml"

fresh
passes "the repository's own pin"

fresh
sed -i.bak -E '0,/^ratio-lang = /s/tag = "[^"]+"/branch = "main"/' "$engine"
fails "a branch in place of the tag"

fresh
sed -i.bak -E '0,/^ratio-lang = /s/tag = "([^"]+)"/tag = "\1", rev = "'"$rev"'"/' "$engine"
fails "a rev beside the tag"

fresh
printf '\n[patch."https://github.com/Densetsu152637/Ratio"]\nratio-eval = { path = "../ratio/crates/ratio-eval" }\n' >>"$work/t/Cargo.toml"
fails "a [patch] of Ratio"

fresh
sed -i.bak -E 's/tag = "v[0-9.]+"/tag = "v9.9.9"/' "$engine"
fails "a Cargo tag that differs from the lock and the release"

fresh
sed -i.bak -E '0,/^ratio-lang = /s/tag = "v[0-9.]+"/tag = "v9.9.9"/' "$engine"
fails "two manifests lines with different tags"

fresh
sed -i.bak "s/#$rev/#$other/" "$work/t/Cargo.lock"
fails "a lock from another commit"

fresh
printf '%s\n' "$other" >"$work/t/harnesses/RATIO_REV"
fails "a RATIO_REV that is not the release's commit"

fresh
printf 'v0.5.1\n' >"$work/t/harnesses/RATIO_REV"
fails "a RATIO_REV that is not a commit id"

fresh
passes "the same tree" "$rev"
fails "a tag whose release is another commit" "$other"

fresh
sed -i.bak "s/rev = \"$rev\"/rev = \"$other\"/" "$work/t/harnesses/driver/Cargo.toml"
fails "a driver pinned to another commit"

# A manifest of its own, added beside the engine's, for the forms below.
extra="$work/t/crates/extra/Cargo.toml"
manifest() {
  mkdir -p "$(dirname "$extra")"
  printf '[package]\nname = "extra"\n\n%s\n' "$1" >"$extra"
}
good="git = \"https://github.com/Densetsu152637/Ratio\", tag = \"$(sed -nE '0,/^ratio-lang = /s/.*tag = "([^"]+)".*/\1/p' "$source_root/crates/imperium-engine/Cargo.toml")\""

fresh
manifest "[dependencies]
ratio = { package = \"ratio-lang\", ${good} }"
passes "a renamed dependency at the tag"

fresh
manifest "[dependencies]
ratio = { package = \"ratio-lang\", git = \"https://github.com/Densetsu152637/Ratio\", branch = \"main\" }"
fails "a renamed dependency on a branch"

fresh
manifest "[dependencies.ratio-lang]
git = \"https://github.com/Densetsu152637/Ratio\"
branch = \"main\""
fails "a [dependencies.ratio-lang] table on a branch"

fresh
manifest "[dev-dependencies.ratio]
package = \"ratio-lang\"
git = \"https://github.com/Densetsu152637/Ratio\"
rev = \"$rev\""
fails "a renamed dependency table by rev"

fresh
manifest "[dependencies]
ratio-lang.git = \"https://github.com/Densetsu152637/Ratio\""
fails "a dotted ratio-lang key"

fresh
manifest "[dependencies]
ratio-lang = { workspace = true }"
passes "a workspace = true dependency"

fresh
mkdir -p "$work/t/.cargo"
printf '[patch."https://github.com/Densetsu152637/Ratio"]\nratio-eval = { path = "x" }\n' >"$work/t/.cargo/config"
fails "a [patch] in the legacy .cargo/config"

fresh
printf '\npatch."https://github.com/Densetsu152637/Ratio".ratio-eval = { path = "x" }\n' >>"$work/t/Cargo.toml"
fails "a dotted patch key"

fresh
printf '\n[ patch."https://github.com/Densetsu152637/Ratio" ]\nratio-eval = { path = "x" }\n' >>"$work/t/Cargo.toml"
fails "a [ patch ] header with spaces"

fresh
awk -v rev="$rev" '
  /^name = "ratio-syntax"$/ { print; skip = 1; next }
  skip && /^source = / { skip = 0; next }
  { print }
' "$source_root/Cargo.lock" >"$work/t/Cargo.lock"
fails "a Ratio crate in the lock with no source"

fresh
printf '\n[replace]\n"ratio-eval:0.5.1" = { path = "x" }\n' >>"$work/t/Cargo.toml"
fails "a [replace] table"

fresh
mkdir -p "$work/t/.cargo"
printf 'paths = ["../ratio"]\n' >"$work/t/.cargo/config.toml"
fails "paths = [...] in Cargo's config"

fresh
cp "$source_root/harnesses/driver/Cargo.lock" "$work/t/harnesses/driver/"
passes "the driver's own lock"
printf '\n[patch."https://github.com/Densetsu152637/Ratio"]\nratio-eval = { path = "x" }\n' >>"$work/t/harnesses/driver/Cargo.toml"
fails "a [patch] of Ratio in the driver"

fresh
cp "$source_root/harnesses/driver/Cargo.lock" "$work/t/harnesses/driver/"
sed -i.bak "s/?rev=$rev#$rev/?rev=$other#$other/" "$work/t/harnesses/driver/Cargo.lock"
fails "a driver lock from another commit"

fresh
awk '
  /^name = "ratio-syntax"$/ { print; skip = 1; next }
  skip && /^source = / { skip = 0; next }
  { print }
' "$source_root/harnesses/driver/Cargo.lock" >"$work/t/harnesses/driver/Cargo.lock"
fails "a driver lock with a Ratio crate from a path"

echo "check-ratio-pin.sh: all cases pass."

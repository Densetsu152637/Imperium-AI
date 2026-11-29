#!/usr/bin/env bash
# One Ratio pin (docs/plans/ratio-host.md, D1 and D11): the harnesses in harnesses/ are checked
# against the Ratio commit in harnesses/RATIO_REV, and the daemon runs them on the `ratio-lang`
# that Cargo resolves, so the two must be the same release. This fails unless:
#
# - harnesses/RATIO_REV is a full commit id;
# - every manifest that names `ratio-lang` takes it from https://github.com/Densetsu152637/Ratio by
#   a `tag` (never a `branch` or a `rev`), and all of them by the same tag;
# - no `[patch]` names Ratio or `ratio-lang` (in Cargo.toml or .cargo/config.toml);
# - every Ratio crate in Cargo.lock comes from that tag at the commit in harnesses/RATIO_REV;
# - the tag is a GitHub release of Ratio whose commit is harnesses/RATIO_REV;
# - the scripted-host driver (harnesses/driver/Cargo.toml) is pinned to the same commit.
#
# Usage: check-ratio-pin.sh [root] (default: the current folder, the repository root).
# RATIO_TAG_COMMIT, when set, stands for the tag's release commit and skips the network (the
# script's own tests use it); otherwise the release is looked up with `gh` and the tag with
# `git ls-remote`.
set -euo pipefail

root="${1:-.}"
repo="https://github.com/Densetsu152637/Ratio"

fail() {
  echo "Ratio pin: $*" >&2
  exit 1
}

rev_file="$root/harnesses/RATIO_REV"
[ -f "$rev_file" ] || fail "harnesses/RATIO_REV is missing"
rev="$(tr -d '[:space:]' <"$rev_file")"
[[ "$rev" =~ ^[0-9a-f]{40}$ ]] || fail "harnesses/RATIO_REV is not a full commit id: $rev"

# Every dependency line that names ratio-lang, in every manifest of the workspace (the driver,
# its own workspace, is checked below).
tag=""
lines=0
while IFS= read -r manifest; do
  while IFS= read -r line; do
    lines=$((lines + 1))
    grep -qF "git = \"$repo\"" <<<"$line" || fail "$manifest: ratio-lang is not taken from $repo: $line"
    if grep -qE '(branch|rev) *=' <<<"$line"; then
      fail "$manifest: ratio-lang must be pinned by a release tag, not a branch or a rev: $line"
    fi
    this="$(sed -nE 's/.*tag = "([^"]+)".*/\1/p' <<<"$line")"
    [ -n "$this" ] || fail "$manifest: ratio-lang has no tag: $line"
    if [ -z "$tag" ]; then
      tag="$this"
    elif [ "$this" != "$tag" ]; then
      fail "$manifest: ratio-lang is pinned to $this here and to $tag elsewhere"
    fi
  done < <(grep -E '^ratio-lang *=' "$manifest" || true)
done < <(find "$root/Cargo.toml" "$root/crates" "$root/apps" -name Cargo.toml -not -path '*/target/*' 2>/dev/null | sort)
[ "$lines" -gt 0 ] || fail "no manifest depends on ratio-lang"
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "the tag $tag is not a release tag (vX.Y.Z)"

for config in "$root/Cargo.toml" "$root/.cargo/config.toml"; do
  [ -f "$config" ] || continue
  # Everything from a [patch...] header to the next header.
  if awk '/^\[patch/ { inpatch = 1; next } /^\[/ { inpatch = 0 } inpatch' "$config" | grep -qiE 'ratio'; then
    fail "$config: a [patch] names Ratio"
  fi
done

lock="$root/Cargo.lock"
[ -f "$lock" ] || fail "Cargo.lock is missing"
want="git+$repo?tag=$tag#$rev"
sources="$(awk '
  $0 == "[[package]]" { n = ""; next }
  /^name = / { n = $3; gsub(/"/, "", n) }
  /^source = / && n ~ /^ratio-/ { s = $3; gsub(/"/, "", s); print n " " s }
' "$lock")"
[ -n "$sources" ] || fail "Cargo.lock holds no Ratio crate"
while read -r name source; do
  [ "$source" = "$want" ] || fail "Cargo.lock has $name from $source, not $want"
done <<<"$sources"
grep -q '^name = "ratio-lang"$' "$lock" || fail "Cargo.lock holds no ratio-lang"

# The tag's release commit.
if [ -n "${RATIO_TAG_COMMIT:-}" ]; then
  tag_commit="$RATIO_TAG_COMMIT"
else
  gh api "repos/Densetsu152637/Ratio/releases/tags/$tag" --jq .tag_name >/dev/null 2>&1 ||
    fail "$tag is not a GitHub release of Ratio"
  # An annotated tag's commit is the peeled ref (`^{}`); a lightweight tag's is the ref itself.
  refs="$(git ls-remote "$repo" "refs/tags/$tag" "refs/tags/$tag^{}")" || fail "could not read the tags of $repo"
  tag_commit="$(awk '$2 ~ /\^\{\}$/ { print $1 }' <<<"$refs")"
  [ -n "$tag_commit" ] || tag_commit="$(awk '{ print $1; exit }' <<<"$refs")"
  [ -n "$tag_commit" ] || fail "$repo has no tag $tag"
fi
[ "$tag_commit" = "$rev" ] ||
  fail "harnesses/RATIO_REV is $rev, but the release $tag is $tag_commit: the packages and the daemon would run different Ratio"

driver="$root/harnesses/driver/Cargo.toml"
if [ -f "$driver" ]; then
  grep -E '^ratio *=' "$driver" | grep -qF "rev = \"$rev\"" ||
    fail "harnesses/driver/Cargo.toml is not pinned to harnesses/RATIO_REV ($rev)"
fi

echo "Ratio pin: ratio-lang $tag at $rev agrees across harnesses/RATIO_REV, the manifests, Cargo.lock and the release."

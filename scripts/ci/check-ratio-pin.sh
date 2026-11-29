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

# Every dependency on ratio-lang, in every manifest of the workspace (the driver, its own
# workspace, is checked below), one spec per line: an inline `ratio-lang = { ... }`, a renamed
# `x = { package = "ratio-lang", ... }`, or a `[...dependencies.<name>]` table (its lines joined)
# whose name or `package` is ratio-lang. Any other way of writing it (`ratio-lang.git = ...`) is
# refused rather than read.
dependency_specs() {
  awk '
    function flush() { if (intable && isratio) print tbl; intable = 0; isratio = 0; tbl = "" }
    /^[ \t]*\[/ {
      flush()
      h = $0; gsub(/[ \t"]/, "", h)
      if (h ~ /dependencies\.[^.]+\]$/) {
        intable = 1
        name = h; sub(/.*dependencies\./, "", name); sub(/\]$/, "", name)
        tbl = "[" name "]"
        if (name == "ratio-lang") isratio = 1
      }
      next
    }
    intable { tbl = tbl " " $0; if ($0 ~ /package[ \t]*=[ \t]*"ratio-lang"/) isratio = 1; next }
    /^[ \t]*"?ratio-lang"?[ \t]*\./ { print "DOTTED " $0; next }
    /^[ \t]*"?ratio-lang"?[ \t]*=/ { print; next }
    /package[ \t]*=[ \t]*"ratio-lang"/ { print; next }
    END { flush() }
  ' "$1"
}

tag=""
lines=0
while IFS= read -r manifest; do
  while IFS= read -r spec; do
    lines=$((lines + 1))
    case "$spec" in
      DOTTED*) [[ "$spec" =~ workspace[[:space:]]*=[[:space:]]*true ]] && continue
        fail "$manifest: write ratio-lang as one inline table or a [dependencies.ratio-lang] table: ${spec#DOTTED }" ;;
    esac
    # Taken from the workspace's own [workspace.dependencies] entry, which is checked there.
    [[ "$spec" =~ workspace[[:space:]]*=[[:space:]]*true ]] && continue
    grep -qE "git[[:space:]]*=[[:space:]]*\"$repo\"" <<<"$spec" || fail "$manifest: ratio-lang is not taken from $repo: $spec"
    if grep -qE '(branch|rev)[[:space:]]*=' <<<"$spec"; then
      fail "$manifest: ratio-lang must be pinned by a release tag, not a branch or a rev: $spec"
    fi
    this="$(sed -nE 's/.*tag[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/p' <<<"$spec")"
    [ -n "$this" ] || fail "$manifest: ratio-lang has no tag: $spec"
    if [ -z "$tag" ]; then
      tag="$this"
    elif [ "$this" != "$tag" ]; then
      fail "$manifest: ratio-lang is pinned to $this here and to $tag elsewhere"
    fi
  done < <(dependency_specs "$manifest")
done < <(find "$root/Cargo.toml" "$root/crates" "$root/apps" -name Cargo.toml -not -path '*/target/*' 2>/dev/null | sort)
[ "$lines" -gt 0 ] || fail "no manifest depends on ratio-lang"
[ -n "$tag" ] || fail "no manifest pins ratio-lang by a tag"
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "the tag $tag is not a release tag (vX.Y.Z)"

# No patch of Ratio, in any form Cargo reads: a [patch...] table (spaces allowed inside the
# brackets), dotted `patch."<source>".<crate> = ...` keys, in a manifest and in both names of
# Cargo's config file; and no source replacement at all (`[replace]`, or `paths = [...]`, which
# overrides any crate by a local folder).
no_override() {
  local config="$1"
  [ -f "$config" ] || return 0
  if awk '
    /^[ \t]*\[[ \t]*patch/ { inpatch = 1; print; next }
    /^[ \t]*\[/ { inpatch = 0 }
    /^[ \t]*"?patch"?[ \t]*\./ { print; next }
    inpatch
  ' "$config" | grep -qiE 'ratio'; then
    fail "$config: a [patch] names Ratio"
  fi
  if grep -qE '^[[:space:]]*\[[[:space:]]*replace' "$config"; then
    fail "$config: a [replace] table, which can swap any crate (Ratio's included)"
  fi
  if grep -qE '^[[:space:]]*"?paths"?[[:space:]]*=' "$config"; then
    fail "$config: paths = [...] overrides crates (Ratio's included) by local folders"
  fi
}
for config in "$root/Cargo.toml" "$root/.cargo/config.toml" "$root/.cargo/config" \
  "$root/harnesses/driver/Cargo.toml" "$root/harnesses/driver/.cargo/config.toml" \
  "$root/harnesses/driver/.cargo/config"; do
  no_override "$config"
done

# Every Ratio crate of `lock` with its source; one with none (a path dependency) is `-`.
lock_sources() {
  awk '
    function done_pkg() { if (n ~ /^ratio-/ && !seen) print n " -" }
    $0 == "[[package]]" { done_pkg(); n = ""; seen = 0; next }
    /^name = / { n = $3; gsub(/"/, "", n) }
    /^source = / && n ~ /^ratio-/ { s = $3; gsub(/"/, "", s); print n " " s; seen = 1 }
    END { done_pkg() }
  ' "$1"
}

lock="$root/Cargo.lock"
[ -f "$lock" ] || fail "Cargo.lock is missing"
want="git+$repo?tag=$tag#$rev"
sources="$(lock_sources "$lock")"
[ -n "$sources" ] || fail "Cargo.lock holds no Ratio crate"
while read -r name source; do
  [ "$source" != "-" ] || fail "Cargo.lock has $name with no source (a path dependency), not $want"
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
  # The driver's own lock: every Ratio crate from the same commit, none from a path.
  driver_lock="$root/harnesses/driver/Cargo.lock"
  if [ -f "$driver_lock" ]; then
    driver_want="git+$repo?rev=$rev#$rev"
    driver_sources="$(lock_sources "$driver_lock")"
    [ -n "$driver_sources" ] || fail "harnesses/driver/Cargo.lock holds no Ratio crate"
    while read -r name source; do
      [ "$source" != "-" ] || fail "harnesses/driver/Cargo.lock has $name with no source (a path dependency)"
      [ "$source" = "$driver_want" ] || fail "harnesses/driver/Cargo.lock has $name from $source, not $driver_want"
    done <<<"$driver_sources"
  fi
fi

echo "Ratio pin: ratio-lang $tag at $rev agrees across harnesses/RATIO_REV, the manifests, Cargo.lock and the release."

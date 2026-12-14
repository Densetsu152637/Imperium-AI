#!/usr/bin/env bash
# Publish one OS's bundles in dist/ into the experimental pre-release for <version>:
#   publish-experimental.sh <version> <sha> <os>
# Each OS (linux, windows, macos) publishes as soon as its own bundles are built and its own CI
# passed, without waiting for the others. The first to arrive creates the release, the others add
# to it; they may run at the same time.
#
# Each OS uploads its own parts, feed-<os>.json (its updater entries) and SHA256SUMS-<os>, beside
# its bundles, and then rebuilds the release's shared files, latest.json, SHA256SUMS and the
# notes, from every part present (experimental-merge.sh). Two publishers can each miss the
# other's part, so each repeats read, rebuild and upload until what it reads back matches what
# the parts it sees produce: whoever writes last then reads back and corrects it, so the files
# end up covering every part.
set -euo pipefail

version="$1" sha="$2" os="$3"
tag="v$version"
repo="${GITHUB_REPOSITORY:?}"
here="$(cd "$(dirname "$0")" && pwd)"
summary="${GITHUB_STEP_SUMMARY:-/dev/null}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

case "$os" in
  linux | windows | macos) ;;
  *) echo "::error::unknown OS '$os'" >&2; exit 1 ;;
esac

# This OS's parts. The feed part is a complete feed for this OS alone (no file when unsigned).
bash "$here/updater-manifest.sh" "$version" "$tag" "dist/feed-$os.json"
(cd dist && sha256sum -- *) > "$work/SHA256SUMS-$os"
mv "$work/SHA256SUMS-$os" "dist/SHA256SUMS-$os"

# retry <attempts> <command...>: GitHub's API refuses an asset write that races another one.
retry() {
  local attempts="$1" n=1
  shift
  until "$@"; do
    if [ "$n" -ge "$attempts" ]; then return 1; fi
    sleep $((n * 5))
    n=$((n + 1))
  done
}

published() { gh api "repos/$repo/releases/tags/$tag" > /dev/null 2>&1; }

# Draft releases of the tag (gh's create makes one while it uploads, then publishes it).
drafts() {
  gh api --paginate "repos/$repo/releases?per_page=100" \
    --jq "[.[] | select(.draft and .tag_name == \"$tag\")] | length" | awk '{n += $1} END {print n + 0}'
}

# The shared files from this OS's parts alone, so a release this job creates is never without
# its feed.
mkdir -p "$work/own"
cp "dist/SHA256SUMS-$os" "$work/own/"
if [ -e "dist/feed-$os.json" ]; then cp "dist/feed-$os.json" "$work/own/"; fi
bash "$here/experimental-merge.sh" "$work/own" "$sha"

create() {
  local files=(dist/* "$work/own/out/SHA256SUMS")
  if [ -e "$work/own/out/latest.json" ]; then files+=("$work/own/out/latest.json"); fi
  # gh creates the release as a draft, uploads the files, then publishes it: installs never see
  # it half uploaded.
  gh release create "$tag" "${files[@]}" --verify-tag --prerelease --latest=false \
    --title "$tag" --notes-file "$work/own/out/notes.md"
}

# Creating the tag is atomic, so exactly one publisher wins it and creates the release; the others
# wait for that release and add to it. A tag left by a publisher that stopped before its release
# was published (no release and no draft for it) is taken over.
if gh api "repos/$repo/git/refs" -f ref="refs/tags/$tag" -f sha="$sha" > /dev/null 2> "$work/tag.err"; then
  echo "Creating $tag with the $os bundles"
  create
elif grep -q "Reference already exists" "$work/tag.err"; then
  if [ "$(gh api "repos/$repo/git/ref/tags/$tag" --jq .object.sha)" != "$sha" ]; then
    echo "::error::$tag exists for another commit; not adding the $sha bundles to it"
    exit 1
  fi
  created=false
  deadline=$(($(date +%s) + 30 * 60))
  until published; do
    if [ "$(drafts)" = 0 ]; then
      echo "$tag exists without a release; creating it with the $os bundles"
      if create; then created=true; break; fi
      # Another publisher created it at the same moment.
      published || exit 1
      break
    fi
    if [ "$(date +%s)" -ge "$deadline" ]; then
      echo "::error::$tag has had only a draft release for 30 minutes; delete the draft and rerun"
      exit 1
    fi
    echo "Waiting for $tag to be published by another OS"
    sleep 20
  done
  if [ "$created" = false ]; then
    echo "Adding the $os bundles to $tag"
    retry 3 gh release upload "$tag" dist/* --clobber
  fi
else
  cat "$work/tag.err" >&2
  exit 1
fi

# Rebuild the shared files until a fresh read matches the parts present.
names() { gh api "repos/$repo/releases/tags/$tag" --jq '.assets[].name'; }
converged=false
for attempt in 1 2 3 4 5 6 7 8; do
  rm -rf "$work/parts" "$work/current"
  mkdir -p "$work/parts" "$work/current"
  parts=()
  while read -r name; do
    case "$name" in feed-*.json | SHA256SUMS-*) parts+=(-p "$name") ;; esac
  done < <(names)
  if [ "${#parts[@]}" -gt 0 ]; then
    gh release download "$tag" -D "$work/parts" "${parts[@]}"
  fi
  bash "$here/experimental-merge.sh" "$work/parts" "$sha"
  expected="$work/parts/out"

  current=()
  for name in latest.json SHA256SUMS; do
    if names | grep -qx "$name"; then current+=(-p "$name"); fi
  done
  if [ "${#current[@]}" -gt 0 ]; then
    gh release download "$tag" -D "$work/current" "${current[@]}" || true
  fi
  # Compared without carriage returns, in case the API normalises line endings.
  gh release view "$tag" --json body --jq .body | tr -d '\r' > "$work/current/notes.md"

  matches=true
  for name in latest.json SHA256SUMS; do
    if [ -e "$expected/$name" ]; then
      cmp -s "$expected/$name" "$work/current/$name" || matches=false
    fi
  done
  if [ "$(tr -d '\r' < "$expected/notes.md")" != "$(cat "$work/current/notes.md")" ]; then
    matches=false
  fi
  if [ "$matches" = true ]; then
    converged=true
    break
  fi

  echo "Updating the shared files of $tag (attempt $attempt)"
  files=("$expected/SHA256SUMS")
  if [ -e "$expected/latest.json" ]; then files+=("$expected/latest.json"); fi
  retry 3 gh release upload "$tag" "${files[@]}" --clobber || true
  retry 3 gh release edit "$tag" --notes-file "$expected/notes.md" || true
  # Let a publisher writing at the same time finish before reading back.
  sleep $((attempt * 3))
done
if [ "$converged" != true ]; then
  echo "::error::the shared files of $tag did not settle; rerun this job to rebuild them"
  exit 1
fi

{
  echo "### Published $os to $tag"
  echo
  if [ -e "$expected/latest.json" ]; then
    echo "Updater feed platforms: $(jq -r '.platforms | keys | join(", ")' "$expected/latest.json")"
  else
    echo "No signed installers, so no updater feed."
  fi
} >> "$summary"

bash "$here/prune-releases.sh" experimental "$tag"

#!/usr/bin/env bash
# The GitHub operations publish-experimental.sh uses, sourced by it (tests source a fake with the
# same functions instead: test-experimental-publish.sh). Releases are addressed by id, so a draft
# is never confused with the published release of the same tag. Needs $repo and GH_TOKEN.

# xgh_ref_create <tag> <sha>: create the tag. 0 created, 3 it already exists, 1 another error.
# GitHub creates a ref atomically, so exactly one caller gets 0.
xgh_ref_create() {
  local err
  if err="$(gh api "repos/$repo/git/refs" -f ref="refs/tags/$1" -f sha="$2" 2>&1 > /dev/null)"; then
    return 0
  fi
  if grep -q "Reference already exists" <<< "$err"; then return 3; fi
  echo "$err" >&2
  return 1
}

# xgh_ref_sha <tag>: the commit the tag points at.
xgh_ref_sha() { gh api "repos/$repo/git/ref/tags/$1" --jq .object.sha; }

# xgh_published_id <tag>: the id of the tag's published release, or nothing.
xgh_published_id() { gh api "repos/$repo/releases/tags/$1" --jq .id 2> /dev/null || true; }

# xgh_drafts <tag>: the tag's draft releases, one `<id> <age in seconds> <publisher OS or ->`
# per line; the publisher is the marker xgh_draft_create puts in the body.
xgh_drafts() {
  gh api --paginate "repos/$repo/releases?per_page=100" --jq "
    .[] | select(.draft and .tag_name == \"$1\")
    | \"\(.id) \(now - (.created_at | fromdateiso8601) | floor) \(
        (.body // \"\") | capture(\"<!-- publisher: (?<os>[a-z]+) -->\").os // \"-\")\""
}

# xgh_draft_create <tag> <notes file> <os>: create a draft pre-release of the tag marked as this
# OS's, and print its id.
xgh_draft_create() {
  gh api "repos/$repo/releases" -f tag_name="$1" -f name="$1" \
    -f body="$(cat "$2")"$'\n\n'"<!-- publisher: $3 -->" \
    -F draft=true -F prerelease=true -f make_latest=false --jq .id
}

# xgh_publish <id>: publish a draft. 0 published, 3 the tag already has a published release.
xgh_publish() {
  local err
  if err="$(gh api -X PATCH "repos/$repo/releases/$1" -F draft=false -f make_latest=false 2>&1 > /dev/null)"; then
    return 0
  fi
  if grep -q "already_exists" <<< "$err"; then return 3; fi
  echo "$err" >&2
  return 1
}

# xgh_delete_release <id>
xgh_delete_release() { gh api -X DELETE "repos/$repo/releases/$1" > /dev/null; }

# xgh_assets <id>: the release's asset names, one per line.
xgh_assets() { gh api "repos/$repo/releases/$1" --jq '.assets[].name'; }

_xgh_asset_id() {
  gh api "repos/$repo/releases/$1" --jq ".assets[] | select(.name == \"$2\") | .id"
}

# _xgh_put <id> <file>: upload one file, replacing an asset of the same name.
_xgh_put() {
  local name asset
  name="$(basename "$2")"
  asset="$(_xgh_asset_id "$1" "$name")" || return 1
  if [ -n "$asset" ]; then gh api -X DELETE "repos/$repo/releases/assets/$asset" > /dev/null || return 1; fi
  curl -fsS --retry 3 -X POST -T "$2"     -H "Authorization: Bearer $GH_TOKEN" -H "Accept: application/vnd.github+json"     -H "Content-Type: application/octet-stream"     "https://uploads.github.com/repos/$repo/releases/$1/assets?name=$(jq -rn --arg n "$name" '$n | @uri')"     > /dev/null
}

# _xgh_get <id> <dir> <name>: download one asset into <dir>.
_xgh_get() {
  local asset
  asset="$(_xgh_asset_id "$1" "$3")" || return 1
  [ -n "$asset" ] || return 1
  gh api "repos/$repo/releases/assets/$asset" -H "Accept: application/octet-stream" > "$2/$3"
}

# xgh_upload <id> <file...>: upload files, replacing assets of the same name. Fails at the first
# file that does not upload (callers run it where errexit is off, so each file is checked).
xgh_upload() {
  local id="$1" file
  shift
  for file in "$@"; do _xgh_put "$id" "$file" || return 1; done
}

# xgh_download <id> <dir> <name...>: download assets into <dir>; fails at the first that fails.
xgh_download() {
  local id="$1" dir="$2" name
  shift 2
  for name in "$@"; do _xgh_get "$id" "$dir" "$name" || return 1; done
}

# xgh_body_get <id> / xgh_body_set <id> <file>: the release notes.
xgh_body_get() { gh api "repos/$repo/releases/$1" --jq '.body // ""'; }
xgh_body_set() { gh api -X PATCH "repos/$repo/releases/$1" -f body="$(cat "$2")" > /dev/null; }

# xgh_prune <tag>: delete the experimental releases the new one replaces.
xgh_prune() { bash "$here/prune-releases.sh" experimental "$1"; }

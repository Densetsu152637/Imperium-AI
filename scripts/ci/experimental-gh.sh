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

# xgh_upload <id> <file...>: upload files, replacing assets of the same name.
xgh_upload() {
  local id="$1" file name asset
  shift
  for file in "$@"; do
    name="$(basename "$file")"
    asset="$(_xgh_asset_id "$id" "$name")"
    if [ -n "$asset" ]; then gh api -X DELETE "repos/$repo/releases/assets/$asset" > /dev/null || true; fi
    curl -fsS --retry 3 -X POST -T "$file" \
      -H "Authorization: Bearer $GH_TOKEN" -H "Accept: application/vnd.github+json" \
      -H "Content-Type: application/octet-stream" \
      "https://uploads.github.com/repos/$repo/releases/$id/assets?name=$(jq -rn --arg n "$name" '$n | @uri')" \
      > /dev/null
  done
}

# xgh_download <id> <dir> <name...>: download assets into <dir>.
xgh_download() {
  local id="$1" dir="$2" name asset
  shift 2
  for name in "$@"; do
    asset="$(_xgh_asset_id "$id" "$name")"
    [ -n "$asset" ] || return 1
    gh api "repos/$repo/releases/assets/$asset" -H "Accept: application/octet-stream" > "$dir/$name"
  done
}

# xgh_body_get <id> / xgh_body_set <id> <file>: the release notes.
xgh_body_get() { gh api "repos/$repo/releases/$1" --jq '.body // ""'; }
xgh_body_set() { gh api -X PATCH "repos/$repo/releases/$1" -f body="$(cat "$2")" > /dev/null; }

# xgh_prune <tag>: delete the experimental releases the new one replaces.
xgh_prune() { bash "$here/prune-releases.sh" experimental "$1"; }

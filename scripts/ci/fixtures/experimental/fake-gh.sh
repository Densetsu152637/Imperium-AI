#!/usr/bin/env bash
# A fake of experimental-gh.sh for test-experimental-publish.sh: the same functions over a
# directory ($FAKE_GH) instead of GitHub. It sources the real library and replaces only its
# GitHub calls, so the real upload and download loops (xgh_upload, xgh_download) are what runs. Creating a tag and publishing a release are atomic
# (exclusive create), as on GitHub, so concurrent publishers race for real. Every upload is logged in order.
#   $FAKE_GH/refs/<tag>/sha                       tags
#   $FAKE_GH/rel/<id>/{tag,draft,created,body}    releases, assets in rel/<id>/assets/
#   $FAKE_GH/pub/<tag>/id                         the tag's published release
#   $FAKE_GH/log                                  `upload <id> <name>`, `publish <id>`, ...
# Hooks: $FAKE_GH/conflict-once (file) makes the next publish find another release published
# first; $FAKE_GH/fail-upload (holding a file name) makes every upload of that file fail.

# shellcheck source=scripts/ci/experimental-gh.sh
source "$(dirname "${BASH_SOURCE[0]}")/../../experimental-gh.sh"

_fake_log() { echo "$*" >> "$FAKE_GH/log"; }

# _fake_claim <file> <content>: create the file, failing if it exists. The shell's own exclusive
# open, because mkdir is no lock: uutils mkdir (Ubuntu 26.04) succeeds for a losing caller.
_fake_claim() { (set -C && echo "$2" > "$1") 2> /dev/null; }

_fake_new_id() {
  local id=1
  until mkdir -p "$FAKE_GH/rel/$id" && _fake_claim "$FAKE_GH/rel/$id/claim" "$id"; do
    id=$((id + 1))
  done
  echo "$id"
}

# fake_release <tag> <draft 0|1> <age seconds> <body>: make a release; prints its id.
fake_release() {
  local id
  id="$(_fake_new_id)"
  mkdir -p "$FAKE_GH/rel/$id/assets"
  echo "$2" > "$FAKE_GH/rel/$id/draft"
  echo $(($(date +%s) - $3)) > "$FAKE_GH/rel/$id/created"
  printf '%s' "$4" > "$FAKE_GH/rel/$id/body"
  # The tag last: xgh_drafts skips a release that has none, so it never reads a half-made one.
  echo "$1" > "$FAKE_GH/rel/$id/tag"
  if [ "$2" = 0 ]; then mkdir -p "$FAKE_GH/pub/$1" && echo "$id" > "$FAKE_GH/pub/$1/id"; fi
  echo "$id"
}

xgh_ref_create() {
  mkdir -p "$FAKE_GH/refs/$1"
  if _fake_claim "$FAKE_GH/refs/$1/sha" "$2"; then
    _fake_log "ref $1"
    return 0
  fi
  return 3
}

xgh_ref_sha() {
  local i
  for i in 1 2 3 4 5 6 7 8 9 10; do
    [ -s "$FAKE_GH/refs/$1/sha" ] && break
    sleep 0.1
  done
  cat "$FAKE_GH/refs/$1/sha"
}

xgh_published_id() { cat "$FAKE_GH/pub/$1/id" 2> /dev/null || true; }

xgh_drafts() {
  local dir id os
  for dir in "$FAKE_GH"/rel/*/; do
    id="$(basename "$dir")"
    [ -s "$dir/tag" ] && [ "$(cat "$dir/tag")" = "$1" ] && [ "$(cat "$dir/draft")" = 1 ] || continue
    os="$(sed -n 's/.*<!-- publisher: \([a-z]*\) -->.*/\1/p' "$dir/body")"
    echo "$id $(($(date +%s) - $(cat "$dir/created"))) ${os:--}"
  done
}

xgh_draft_create() {
  local id
  id="$(fake_release "$1" 1 0 "$(cat "$2")"$'\n\n'"<!-- publisher: $3 -->")"
  _fake_log "draft $id $3"
  echo "$id"
}

xgh_publish() {
  local tag
  tag="$(cat "$FAKE_GH/rel/$1/tag")"
  if [ -e "$FAKE_GH/conflict-once" ]; then
    rm "$FAKE_GH/conflict-once"
    fake_release "$tag" 0 0 "published by another job" > /dev/null
    _fake_log "other-published $tag"
  fi
  mkdir -p "$FAKE_GH/pub/$tag"
  if _fake_claim "$FAKE_GH/pub/$tag/id" "$1"; then
    echo 0 > "$FAKE_GH/rel/$1/draft"
    _fake_log "publish $1"
    return 0
  fi
  return 3
}

xgh_delete_release() { rm -rf "${FAKE_GH:?}/rel/$1"; _fake_log "delete $1"; }

xgh_assets() { ls "$FAKE_GH/rel/$1/assets"; }

_xgh_put() {
  local name
  name="$(basename "$2")"
  if [ "$(cat "$FAKE_GH/fail-upload" 2> /dev/null)" = "$name" ]; then
    _fake_log "failed-upload $1 $name"
    return 1
  fi
  cp "$2" "$FAKE_GH/rel/$1/assets/.$name.tmp"
  mv "$FAKE_GH/rel/$1/assets/.$name.tmp" "$FAKE_GH/rel/$1/assets/$name"
  _fake_log "upload $1 $name"
}

_xgh_get() { cp "$FAKE_GH/rel/$1/assets/$3" "$2/$3"; }

xgh_body_get() { cat "$FAKE_GH/rel/$1/body"; }
xgh_body_set() { cp "$2" "$FAKE_GH/rel/$1/body"; }
xgh_prune() { _fake_log "prune $1"; }

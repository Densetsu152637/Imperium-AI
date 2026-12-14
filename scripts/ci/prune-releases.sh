#!/usr/bin/env bash
# Keep one release per channel: delete the channel's other releases and their tags after a new
# one is published, so the update feed always has a release to point at.
# Usage: prune-releases.sh <experimental|main|main-pre> <tag just published>
#   experimental  deletes every other vX.Y.N-experimental release (and older -experimental.N
#                 names), except the newest release holding each OS's build: each OS publishes
#                 on its own, so an OS whose latest build is in an older release keeps that one
#                 (experimental-prune-plan.sh)
#   main          deletes every other main release (stable and pre-release)
#   main-pre      deletes other main pre-releases only, keeping the stable release the main
#                 update feed points at
# Other releases, such as runtime packs, are never touched.
set -euo pipefail

channel="$1" keep="$2"

if [ "$channel" = experimental ]; then
  here="$(cd "$(dirname "$0")" && pwd)"
  gh api --paginate "repos/${GITHUB_REPOSITORY:?}/releases?per_page=100" \
    --jq '.[] | {id, tag_name, draft, age: (now - (.created_at | fromdateiso8601) | floor), assets: [.assets[].name]}' |
    jq -s . | bash "$here/experimental-prune-plan.sh" "$keep" "${EXPERIMENTAL_STALE_SECONDS:-1500}" |
    while read -r kind what; do
      # Two OSes of one build can prune at the same time; a release the other already deleted
      # is not an error.
      if [ "$kind" = release ]; then
        echo "Replacing $what with $keep"
        gh release delete "$what" --yes --cleanup-tag || echo "::warning::could not delete $what"
      else
        echo "Deleting leftover draft $what"
        gh api -X DELETE "repos/$GITHUB_REPOSITORY/releases/$what" ||
          echo "::warning::could not delete draft $what"
      fi
    done
  exit 0
fi

gh release list --limit 200 --json tagName,isPrerelease \
  --jq '.[] | "\(.tagName) \(.isPrerelease)"' |
  while read -r tag prerelease; do
    [ "$tag" = "$keep" ] && continue
    [[ "$tag" == v* ]] || continue
    experimental=false
    if [[ "$tag" == *-experimental* ]]; then experimental=true; fi
    case "$channel" in
      main) [ "$experimental" = false ] || continue ;;
      main-pre) [ "$experimental" = false ] && [ "$prerelease" = true ] || continue ;;
      *) echo "::error::unknown channel $channel" >&2; exit 1 ;;
    esac
    echo "Replacing $tag with $keep"
    gh release delete "$tag" --yes --cleanup-tag
  done

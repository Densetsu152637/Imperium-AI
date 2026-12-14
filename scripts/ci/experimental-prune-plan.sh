#!/usr/bin/env bash
# Decide which experimental releases to delete: experimental-prune-plan.sh <tag to keep> < releases.json
# releases.json is a JSON array of {id, tag_name, draft, assets: [names]} for every release.
# Prints `release <tag>` for each published experimental release to delete (with its tag) and
# `draft <id>` for each leftover draft of an experimental tag that already has a published release
# (a publisher that lost the race to create it; deleted by id so the tag stays).
#
# Each OS publishes into a release on its own (publish-experimental.sh), so the newest release
# need not hold every platform. Kept: <tag to keep>, and for each OS family (linux, windows,
# macos) the newest release that holds its build, marked by its SHA256SUMS-<os> part. A release
# without any SHA256SUMS-<os> part predates per-OS publishing and holds every family. Other
# drafts are left alone: one may be a release being created right now.
set -euo pipefail

keep="$1"

jq -r --arg keep "$keep" '
  # Newest first by X.Y.N (and the .N of older -experimental.N names); unparsable tags sort last.
  def order:
    (.tag_name | capture("^v(?<x>[0-9]+)[.](?<y>[0-9]+)[.](?<n>[0-9]+)-experimental(?:[.](?<m>[0-9]+))?$")?
      | [.x, .y, .n, (.m // "0")] | map(tonumber)) // [-1];
  def families:
    [.assets[] | select(startswith("SHA256SUMS-")) | ltrimstr("SHA256SUMS-")] as $parts
    | if ($parts | length) > 0 then $parts else ["linux", "windows", "macos"] end;
  [.[] | select(.tag_name | test("^v.*-experimental"))] as $experimental
  | [$experimental[] | select(.draft | not)] | sort_by(order) | reverse | . as $published
  | ([$keep] + [("linux", "windows", "macos") as $os
        | first($published[] | select(families | index($os)) | .tag_name) // empty]) as $kept
  | ([$published[] | .tag_name | select(. as $t | $kept | index($t) | not)] | map("release " + .)[]),
    ($experimental[] | select(.draft) | select(.tag_name as $t | $published | map(.tag_name) | index($t))
      | "draft \(.id)")
'

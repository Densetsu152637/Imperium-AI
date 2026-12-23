#!/usr/bin/env bash
# Decide which experimental releases to delete:
#   experimental-prune-plan.sh <tag to keep> [stale seconds, default 1500] < releases.json
# releases.json is a JSON array of {id, tag_name, draft, age (seconds since it was created),
# assets: [names]} for every release.
# Prints `release <tag>` for each published experimental release to delete (with its tag) and
# `draft <id>` for each leftover draft: one of a tag that already has a published release (a
# publisher that lost the race to publish it), or of a version older than <tag to keep> (a
# creator that stopped), in both cases only past the stale limit: publications of other commits and
# systems run at the same time. Drafts are deleted by id, so a published release's tag stays. A draft of
# a published tag younger than the stale limit is kept: its job may still be running (a creator
# overtaken by a takeover is uploading into it, and joins the published release once it fails to
# publish it); publish-experimental.sh takes over only drafts older than the same limit.
#
# Each OS publishes into a release on its own (publish-experimental.sh), so the newest release
# need not hold every platform. Kept: <tag to keep>, and for each OS family (linux, windows,
# macos) the newest release that holds its build, marked by its SHA256SUMS-<os> part. A release
# without any SHA256SUMS-<os> part predates per-OS publishing and holds every family. Drafts of
# the kept version or newer are left alone: one may be a release being created right now.
# Only tags of the experimental form (vX.Y.N-experimental, or the older vX.Y.N-experimental.M)
# are considered; nothing else is ever deleted.
set -euo pipefail

keep="$1" stale="${2:-1500}"

jq -r --arg keep "$keep" --argjson stale "$stale" '
  # Newest first by X.Y.N (and the .M of older -experimental.M names).
  def version:
    capture("^v(?<x>[0-9]+)[.](?<y>[0-9]+)[.](?<n>[0-9]+)-experimental(?:[.](?<m>[0-9]+))?$")
    | [.x, .y, .n, (.m // "0")] | map(tonumber);
  def order: .tag_name | version;
  def families:
    [.assets[] | select(startswith("SHA256SUMS-")) | ltrimstr("SHA256SUMS-")] as $parts
    | if ($parts | length) > 0 then $parts else ["linux", "windows", "macos"] end;
  [.[] | select(.tag_name | test("^v[0-9]+[.][0-9]+[.][0-9]+-experimental([.][0-9]+)?$"))] as $experimental
  | (($keep | version?) // [-1]) as $keep_order
  | [$experimental[] | select(.draft | not)] | sort_by(order) | reverse | . as $published
  | ([$keep] + [("linux", "windows", "macos") as $os
        | first($published[] | select(families | index($os)) | .tag_name) // empty]) as $kept
  | ([$published[] | .tag_name | select(. as $t | $kept | index($t) | not)] | map("release " + .)[]),
    ($experimental[] | select(.draft)
      | select((.age // 0) >= $stale
          and ((.tag_name as $t | $published | map(.tag_name) | index($t)) or (order < $keep_order)))
      | "draft \(.id)")
'

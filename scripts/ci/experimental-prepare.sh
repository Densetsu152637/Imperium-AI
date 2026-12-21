#!/usr/bin/env bash
# Compute the experimental release's version: X.Y.<run number>-experimental, where X.Y comes
# from the desktop app's version (for example v0.2.9-experimental). The run number only grows,
# so each build updates the one before it. Also says which commit is built (the checked-out one:
# the workflow runs after CI's workflow_run and checks out the commit CI tested) and whether that
# commit changed documentation only (`docs_only=true`: Markdown under docs/ is in no bundle, so
# nothing is built; the same rule as CI's documentation fast path, scripts/ci/detect.sh).
set -euo pipefail

out="${GITHUB_OUTPUT:-/dev/stdout}"
conf=apps/desktop/src-tauri/tauri.conf.json

if [ "${GITHUB_REF_NAME:-}" != experimental ]; then
  echo "::error::Experimental releases are built from the experimental branch, not ${GITHUB_REF_NAME:-this ref}."
  exit 1
fi

# A docs-only commit: one parent, and every path added or modified is Markdown under docs/. A merge
# commit, a deletion, a rename and a manual run (workflow_dispatch) always build.
docs_only=false
if [ "${GITHUB_EVENT_NAME:-}" = workflow_run ] && [ "$(git rev-list --parents -n 1 HEAD | wc -w | tr -d ' ')" = 2 ] &&
  changed="$(git diff --name-status --no-renames HEAD~1 HEAD)" && [ -n "$changed" ] &&
  ! awk -F '\t' '!(($1 == "A" || $1 == "M") && $2 ~ /^docs\/.+[.]md$/) { found = 1 } END { exit !found }' <<< "$changed"; then
  docs_only=true
fi

base="$(jq -r .version "$conf")"
base="${base%%-*}"
{
  echo "sha=$(git rev-parse HEAD)"
  echo "version=${base%.*}.${GITHUB_RUN_NUMBER:?}-experimental"
  echo "docs_only=$docs_only"
} >> "$out"
if [ "$docs_only" = true ]; then
  echo "Documentation only: nothing to build or publish for $(git rev-parse --short HEAD)." >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
fi

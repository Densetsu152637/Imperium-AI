#!/usr/bin/env bash
# Python sidecar checks, shared by local development and CI.
# Usage: check-python.sh [media|cas]   (media by default, so the media job is unchanged)
set -euo pipefail

sidecar="${1:-media}"
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root/sidecars/$sidecar"

# The test run is a cap unit (4 GiB; IMPERIUM_TEST_MEMORY_MB changes it, 0 turns it off), so a
# runaway test is stopped instead of taking the machine down, wherever it is run from.
capped() {
  bash "$root/scripts/limited.sh" "${IMPERIUM_TEST_MEMORY_MB:-4096}" -- "$@"
}

case "$sidecar" in
  media)
    uv sync --locked
    uv run ruff check .
    capped uv run pytest
    ;;
  cas)
    # --no-build: the lock holds dependencies only (`package = false`), so no build backend runs.
    uv sync --locked --no-build
    uv run ruff check .
    uv run ruff format --check .
    capped uv run pytest
    ;;
  *)
    echo "unknown sidecar: $sidecar (expected media or cas)" >&2
    exit 2
    ;;
esac

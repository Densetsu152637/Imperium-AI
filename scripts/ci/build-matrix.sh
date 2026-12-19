#!/usr/bin/env bash
# Print build.yml's bundle matrix as `matrix=<json>` (to $GITHUB_OUTPUT when set):
#   build-matrix.sh <os> <macos-target>
# <os>            all, or a comma-separated list of linux, windows and macos
# <macos-target>  universal (one app for Apple silicon and Intel Macs) or arm64 (Apple silicon only)
# The defaults, all and universal, are the full release set.
set -euo pipefail

os="${1:-all}" macos="${2:-universal}"
out="${GITHUB_OUTPUT:-/dev/stdout}"

# The rows (id, runner, rust targets, tauri target, bundles) are in build-matrix.rows, which
# check-runner-routing.py parses in full: every runner there must be a hosted label.
case "$macos" in
  universal | arm64) ;;
  *) echo "::error::unknown macOS target '$macos' (universal or arm64)" >&2; exit 1 ;;
esac
rows=()
while IFS= read -r line; do
  case "$line" in "" | "#"*) continue ;; esac
  rows+=("$line")
done < "$(dirname "$0")/build-matrix.rows"

wanted=",${os// /},"
for family in ${wanted//,/ }; do
  case "$family" in
    all | linux | windows | macos) ;;
    *) echo "::error::unknown OS '$family' (all, linux, windows, macos)" >&2; exit 1 ;;
  esac
done

include=""
for row in "${rows[@]}"; do
  read -r id runner rust_targets tauri_target bundles <<< "$row"
  family="${id%%-*}"
  # Of the macOS rows only the one for the chosen target.
  if [ "$family" = macos ] && [ "$id" != "macos-$macos" ]; then continue; fi
  if [ "$wanted" != ",all," ] && [[ "$wanted" != *",$family,"* ]]; then continue; fi
  include+="${include:+,}{\"id\":\"$id\",\"runner\":\"$runner\",\"rust_targets\":\"$rust_targets\",\"tauri_target\":\"$tauri_target\",\"bundles\":\"$bundles\"}"
done

if [ -z "$include" ]; then
  echo "::error::no bundles selected for OS '$os'" >&2
  exit 1
fi
echo "matrix={\"include\":[$include]}" >> "$out"

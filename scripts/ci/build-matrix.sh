#!/usr/bin/env bash
# Print build.yml's bundle matrix as `matrix=<json>` (to $GITHUB_OUTPUT when set):
#   build-matrix.sh <os> <macos-target>
# <os>            all, or a comma-separated list of linux, windows and macos
# <macos-target>  universal (one app for Apple silicon and Intel Macs) or arm64 (Apple silicon only)
# The defaults, all and universal, are the full release set.
set -euo pipefail

os="${1:-all}" macos="${2:-universal}"
out="${GITHUB_OUTPUT:-/dev/stdout}"

# id runner rust-targets tauri-target bundles. The runner is NOT emitted: the generated matrix names
# only an id, and build.yml maps ids to hosted labels (scripts/ci/check-runner-routing.py checks the map).
rows=(
  "linux-x64 ubuntu-22.04 x86_64-unknown-linux-gnu x86_64-unknown-linux-gnu appimage,deb,rpm"
  "linux-arm64 ubuntu-22.04-arm aarch64-unknown-linux-gnu aarch64-unknown-linux-gnu appimage,deb,rpm"
  "windows-x64 windows-latest x86_64-pc-windows-msvc x86_64-pc-windows-msvc msi,nsis"
  "windows-arm64 windows-11-arm aarch64-pc-windows-msvc aarch64-pc-windows-msvc nsis"
)
case "$macos" in
  universal) rows+=("macos-universal macos-latest aarch64-apple-darwin,x86_64-apple-darwin universal-apple-darwin app,dmg") ;;
  arm64) rows+=("macos-arm64 macos-latest aarch64-apple-darwin aarch64-apple-darwin app,dmg") ;;
  *) echo "::error::unknown macOS target '$macos' (universal or arm64)" >&2; exit 1 ;;
esac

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
  if [ "$wanted" != ",all," ] && [[ "$wanted" != *",$family,"* ]]; then continue; fi
  include+="${include:+,}{\"id\":\"$id\",\"rust_targets\":\"$rust_targets\",\"tauri_target\":\"$tauri_target\",\"bundles\":\"$bundles\"}"
done

if [ -z "$include" ]; then
  echo "::error::no bundles selected for OS '$os'" >&2
  exit 1
fi
echo "matrix={\"include\":[$include]}" >> "$out"

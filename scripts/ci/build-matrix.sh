#!/usr/bin/env bash
# Print build.yml's bundle matrix as `matrix=<json>` (to $GITHUB_OUTPUT when set):
#   build-matrix.sh <os> <macos-target> <arch>
# <os>            all, or a comma-separated list of linux, windows and macos
# <macos-target>  universal (one app for Apple silicon and Intel Macs) or arm64 (Apple silicon only)
# <arch>          all, or x64 for the x86-64 bundles only (Linux x64, Windows x64; the bundle check of a
#                 pull request into experimental builds those two: the arm and macOS bundles are built
#                 on the push to experimental, or on a pull request into main)
# The defaults, all, universal and all, are the full release set.
set -euo pipefail

os="${1:-all}" macos="${2:-universal}" arch="${3:-all}"
out="${GITHUB_OUTPUT:-/dev/stdout}"

# id runner rust-targets tauri-target bundles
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

case "$arch" in
  all | x64) ;;
  *) echo "::error::unknown architecture '$arch' (all or x64)" >&2; exit 1 ;;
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
  if [ "$arch" = x64 ] && [[ "$id" != *-x64 ]]; then continue; fi
  include+="${include:+,}{\"id\":\"$id\",\"runner\":\"$runner\",\"rust_targets\":\"$rust_targets\",\"tauri_target\":\"$tauri_target\",\"bundles\":\"$bundles\"}"
done

if [ -z "$include" ]; then
  echo "::error::no bundles selected for OS '$os'" >&2
  exit 1
fi
echo "matrix={\"include\":[$include]}" >> "$out"

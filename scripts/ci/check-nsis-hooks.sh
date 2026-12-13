#!/usr/bin/env bash
# Checks that the Windows installer's hooks free every binary the bundle ships beside the app, so
# an update never leaves one stale because a running process held it open (an MCP client running
# `imperium mcp-serve`): check-nsis-hooks.sh [hooks.nsh]. The shipped binaries are the sidecars
# build-desktop.sh passes as externalBin.
set -euo pipefail

hooks="${1:-apps/desktop/src-tauri/windows/hooks.nsh}"
script="$(dirname "$0")/build-desktop.sh"

mapfile -t bins < <(grep externalBin "$script" | grep -o 'binaries/[a-z-]*' | sed 's|binaries/||' | sort -u)
[ "${#bins[@]}" -ge 3 ] || { echo "::error::found no sidecars in $script" >&2; exit 1; }

status=0
grep -q 'Rename "\$INSTDIR\\${name}.exe"' "$hooks" || {
  echo "::error::$hooks does not rename a locked binary aside" >&2; status=1; }
for bin in "${bins[@]}"; do
  grep -q "insertmacro ImperiumFreeBinary \"$bin\"" "$hooks" || {
    echo "::error::$hooks does not replace the bundled $bin.exe when it is running" >&2; status=1; }
  grep -q "insertmacro ImperiumVerifyBinary \"$bin\"" "$hooks" || {
    echo "::error::$hooks does not verify the bundled $bin.exe after install" >&2; status=1; }
done
grep -q 'Abort ' "$hooks" || {
  echo "::error::$hooks does not abort when a binary cannot be freed" >&2; status=1; }
grep -q 'insertmacro ImperiumDeleteStale' "$hooks" || {
  echo "::error::$hooks does not remove leftover .stale copies" >&2; status=1; }
exit "$status"

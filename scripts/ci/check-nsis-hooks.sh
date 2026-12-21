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
fail() { echo "::error::$hooks $1" >&2; status=1; }
grep -q 'Rename "\$INSTDIR\\${name}.exe"' "$hooks" || fail "does not rename a locked binary aside"
grep -q 'Abort ' "$hooks" || fail "does not abort when a binary cannot be freed"
grep -q 'insertmacro ImperiumDeleteStale' "$hooks" || fail "does not remove leftover .stale copies"
for bin in "${bins[@]}"; do
  grep -q "insertmacro ImperiumAside \"$bin\"" "$hooks" || fail "does not replace the bundled $bin.exe when it is running"
  grep -q "insertmacro ImperiumUndo \"$bin\"" "$hooks" || fail "does not roll back the bundled $bin.exe when another cannot be freed"
  grep -q "insertmacro ImperiumVerifyBinary \"$bin\"" "$hooks" || fail "does not verify the bundled $bin.exe after install"
done
# The sidecars are only touched over an existing install (inside the imperium-desktop.exe guard).
guard="$(grep -nF 'FileExists} "$INSTDIR\imperium-desktop.exe"' "$hooks" | head -1 | cut -d: -f1 || true)"
free="$(grep -n 'insertmacro ImperiumFreeAll' "$hooks" | head -1 | cut -d: -f1 || true)"
{ [ -n "$guard" ] && [ -n "$free" ] && [ "$free" -gt "$guard" ]; } ||
  fail "frees the binaries outside the existing-install guard"
for n in 0 1 2; do
  grep -q "StrCpy \$ImperiumAside$n \"!\"" "$hooks" || fail "does not initialise \$ImperiumAside$n before the rename"
done
exit "$status"

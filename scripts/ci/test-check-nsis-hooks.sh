#!/usr/bin/env bash
# Tests check-nsis-hooks.sh: the real hooks pass, and hooks that skip the CLI fail.
set -euo pipefail
cd "$(dirname "$0")/../.."

bash scripts/ci/check-nsis-hooks.sh
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
grep -v 'ImperiumAside "imperium" \$ImperiumAside1$' apps/desktop/src-tauri/windows/hooks.nsh > "$work/hooks.nsh"
if out="$(bash scripts/ci/check-nsis-hooks.sh "$work/hooks.nsh" 2>&1)"; then
  echo "the check passed hooks that leave imperium.exe unreplaced" >&2; exit 1
fi
grep -q 'bundled imperium.exe' <<<"$out" || { echo "wrong failure: $out" >&2; exit 1; }
grep -v 'ImperiumVerifyBinary "imperium-script"$' apps/desktop/src-tauri/windows/hooks.nsh > "$work/noverify.nsh"
if out="$(bash scripts/ci/check-nsis-hooks.sh "$work/noverify.nsh" 2>&1)"; then
  echo "the check passed hooks that do not verify imperium-script.exe" >&2; exit 1
fi
grep -q 'verify the bundled imperium-script.exe' <<<"$out" || { echo "wrong failure: $out" >&2; exit 1; }
grep -v 'ImperiumUndo "imperium"' apps/desktop/src-tauri/windows/hooks.nsh > "$work/norollback.nsh"
if out="$(bash scripts/ci/check-nsis-hooks.sh "$work/norollback.nsh" 2>&1)"; then
  echo "the check passed hooks without a rollback" >&2; exit 1
fi
grep -q 'roll back the bundled imperium.exe' <<<"$out" || { echo "wrong failure: $out" >&2; exit 1; }
{ echo '!insertmacro ImperiumFreeAll'; cat apps/desktop/src-tauri/windows/hooks.nsh; } > "$work/unguarded.nsh"
if out="$(bash scripts/ci/check-nsis-hooks.sh "$work/unguarded.nsh" 2>&1)"; then
  echo "the check passed hooks that free binaries outside the guard" >&2; exit 1
fi
grep -v 'StrCpy \$ImperiumAside1 "!"' apps/desktop/src-tauri/windows/hooks.nsh > "$work/noinit.nsh"
if out="$(bash scripts/ci/check-nsis-hooks.sh "$work/noinit.nsh" 2>&1)"; then
  echo "the check passed hooks that leave a rollback variable uninitialised" >&2; exit 1
fi
grep -q 'initialise .ImperiumAside1' <<<"$out" || { echo "wrong failure: $out" >&2; exit 1; }
echo "check-nsis-hooks tests passed"

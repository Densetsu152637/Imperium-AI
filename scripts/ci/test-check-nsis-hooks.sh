#!/usr/bin/env bash
# Tests check-nsis-hooks.sh: the real hooks pass, and hooks that skip the CLI fail.
set -euo pipefail
cd "$(dirname "$0")/../.."

bash scripts/ci/check-nsis-hooks.sh
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
grep -v 'ImperiumFreeBinary "imperium"$' apps/desktop/src-tauri/windows/hooks.nsh > "$work/hooks.nsh"
if out="$(bash scripts/ci/check-nsis-hooks.sh "$work/hooks.nsh" 2>&1)"; then
  echo "the check passed hooks that leave imperium.exe unreplaced" >&2; exit 1
fi
grep -q 'bundled imperium.exe' <<<"$out" || { echo "wrong failure: $out" >&2; exit 1; }
grep -v 'ImperiumVerifyBinary "imperium-script"$' apps/desktop/src-tauri/windows/hooks.nsh > "$work/noverify.nsh"
if out="$(bash scripts/ci/check-nsis-hooks.sh "$work/noverify.nsh" 2>&1)"; then
  echo "the check passed hooks that do not verify imperium-script.exe" >&2; exit 1
fi
grep -q 'verify the bundled imperium-script.exe' <<<"$out" || { echo "wrong failure: $out" >&2; exit 1; }
echo "check-nsis-hooks tests passed"

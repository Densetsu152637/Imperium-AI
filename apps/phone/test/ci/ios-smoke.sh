#!/usr/bin/env bash
# ios-smoke.sh <App.app> <out-dir>: boot an iPhone simulator, install and launch the app, and
# wait for the page's ready line in the simulator's unified log. Exit 0 only when the line appears.
# Run by the phone workflow's ios-sim-smoke job on a macOS runner.
set -uo pipefail
app="$1"
out="$2"
app_id=io.github.densetsu152637.imperium.phone
ready=IMPERIUM_PHONE_READY
mkdir -p "$out"
# simctl resolves --stdout/--stderr paths inside the simulator service, so pass absolute paths.
out=$(cd "$out" && pwd)
dev=$(xcrun simctl list devices available -j \
  | jq -r '[.devices | to_entries[] | select(.key | test("iOS")) | .value[] | select(.name | test("^iPhone"))] | last | .udid')
[[ -n "$dev" && "$dev" != "null" ]] || { echo "no iPhone simulator"; xcrun simctl list devices available; exit 1; }
xcrun simctl list devices available | grep "$dev" | sed 's/^ */simulator: /'
xcrun simctl boot "$dev" || true
xcrun simctl bootstatus "$dev" -b
xcrun simctl install "$dev" "$app" || exit 1
# Tauri's iOS entry point redirects the app's stdout and stderr into os_log (subsystem = bundle id,
# debug builds), so the ready line is read from the unified log. --stdout/--stderr only catch what the
# app writes before that redirect, for diagnosis (--console-pty needs a tty, which CI does not have).
xcrun simctl launch --terminate-running-process \
  --stdout="$out/ios-stdout.txt" --stderr="$out/ios-console.txt" "$dev" "$app_id" || exit 1
ok=1
for _ in $(seq 1 60); do
  sleep 2
  xcrun simctl spawn "$dev" log show --last 10m --style compact \
    --predicate "subsystem == \"$app_id\"" > "$out/ios-oslog.txt" 2>&1
  if grep -q "$ready" "$out/ios-oslog.txt" "$out/ios-console.txt" "$out/ios-stdout.txt" 2>/dev/null; then
    ok=0
    break
  fi
done
xcrun simctl io "$dev" screenshot "$out/screen.png" || true
xcrun simctl terminate "$dev" "$app_id" 2>/dev/null || true
xcrun simctl shutdown "$dev" || true
if [[ $ok -eq 0 ]]; then
  grep -h "$ready" "$out/ios-oslog.txt" "$out/ios-console.txt" "$out/ios-stdout.txt" | tail -1
else
  echo "the ready line never appeared; the end of the app's log and output:"
  tail -60 "$out/ios-oslog.txt" "$out/ios-console.txt" "$out/ios-stdout.txt" 2>/dev/null
fi
exit $ok

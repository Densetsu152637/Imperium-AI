#!/usr/bin/env bash
# ios-run.sh <App.app>: boot a simulator, install and launch the app, wait for the self-test,
# and collect results, console output and a screenshot into ci-out/.
set -uo pipefail
app="$1"
app_id=io.github.densetsu152637.imperium.ph0spike
out=ci-out
mkdir -p "$out"
dev=$(xcrun simctl list devices available -j \
  | jq -r '[.devices | to_entries[] | select(.key | test("iOS")) | .value[] | select(.name | test("^iPhone"))] | last | .udid')
[[ -n "$dev" && "$dev" != "null" ]] || { echo "no iPhone simulator"; xcrun simctl list devices available; exit 1; }
xcrun simctl list devices available | grep "$dev" | sed 's/^ */simulator: /'
xcrun simctl boot "$dev" || true
xcrun simctl bootstatus "$dev" -b
xcrun simctl install "$dev" "$app" || exit 1
xcrun simctl launch --console-pty --terminate-running-process "$dev" "$app_id" > "$out/ios-console.txt" 2>&1 &
launcher=$!
ok=1
for _ in $(seq 1 90); do
  sleep 2
  container=$(xcrun simctl get_app_container "$dev" "$app_id" data 2>/dev/null) || continue
  f=$(find "$container" -name ph0-results.json 2>/dev/null | head -1)
  if [[ -n "$f" ]] && jq -e '.stage == "complete"' "$f" > /dev/null 2>&1; then
    echo "results file: $f"
    cp "$f" "$out/results.json"; ok=0; break
  fi
done
xcrun simctl io "$dev" screenshot "$out/screen.png" || true
kill "$launcher" 2>/dev/null || true
xcrun simctl terminate "$dev" "$app_id" 2>/dev/null || true
if [[ $ok -ne 0 ]]; then
  grep -o 'PH0RESULT .*' "$out/ios-console.txt" | tail -1 | sed 's/^PH0RESULT //' > "$out/results.json" || true
  jq -e '.stage == "complete"' "$out/results.json" > /dev/null 2>&1 && ok=0
fi
tail -40 "$out/ios-console.txt"
jq . "$out/results.json" 2>/dev/null || cat "$out/results.json"
xcrun simctl shutdown "$dev" || true
exit $ok

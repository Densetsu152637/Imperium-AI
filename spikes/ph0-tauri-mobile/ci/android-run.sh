#!/usr/bin/env bash
# android-run.sh: install and launch the debug APK on the running emulator, wait for the
# self-test, and collect results, logcat and a screenshot into ci-out/.
set -uo pipefail
app_id=io.github.densetsu152637.imperium.ph0spike
out=ci-out
mkdir -p "$out"
adb wait-for-device
adb shell getprop ro.build.version.release | sed 's/^/android version: /'
adb shell getprop ro.product.cpu.abi | sed 's/^/abi: /'
# The emulator reaches the job's test server through adb reverse on the same loopback ports.
adb reverse tcp:8443 tcp:8443
adb reverse tcp:8444 tcp:8444
apk=$(find src-tauri/gen/android/app/build/outputs/apk -name '*.apk' | head -1)
echo "apk: $apk"
adb install -r "$apk" || exit 1
adb logcat -c
adb shell monkey -p "$app_id" -c android.intent.category.LAUNCHER 1
ok=1
for _ in $(seq 1 90); do
  sleep 2
  # One argument string so the device shell, not the runner's, parses it.
  rel=$(adb shell "run-as $app_id find . -name ph0-results.json 2>/dev/null" | tr -d '\r' | head -1)
  [[ -n "$rel" ]] || continue
  if adb exec-out run-as "$app_id" cat "$rel" > "$out/results.json" 2>/dev/null \
    && jq -e '.stage == "complete"' "$out/results.json" > /dev/null 2>&1; then
    echo "results file: $rel"
    ok=0; break
  fi
done
adb exec-out screencap -p > "$out/screen.png" || true
adb logcat -d > "$out/logcat.txt" || true
if [[ $ok -ne 0 ]]; then
  # Fall back to the log line if the file was not readable.
  grep -o 'PH0RESULT .*' "$out/logcat.txt" | tail -1 | sed 's/^PH0RESULT //' > "$out/results.json" || true
  jq -e '.stage == "complete"' "$out/results.json" > /dev/null 2>&1 && ok=0
fi
grep -E 'PH0|AndroidRuntime|FATAL|Tauri|chromium.*CSP' "$out/logcat.txt" | tail -60
jq . "$out/results.json" 2>/dev/null || cat "$out/results.json"
exit $ok

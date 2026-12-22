#!/usr/bin/env bash
# android-smoke.sh <apk> <out-dir>: install and launch the debug APK on the running emulator and
# wait for the page's ready line in logcat. Exit 0 only when the line appears. Run by the phone
# workflow's android-smoke job (through the emulator action), never needed on a development machine.
set -uo pipefail
apk="$1"
out="$2"
app_id=io.github.densetsu152637.imperium.phone
ready=IMPERIUM_PHONE_READY
mkdir -p "$out"
adb wait-for-device
adb shell getprop ro.build.version.release | sed 's/^/android version: /'
adb shell getprop ro.product.cpu.abi | sed 's/^/abi: /'
adb install -r "$apk" || exit 1
adb logcat -c
adb shell monkey -p "$app_id" -c android.intent.category.LAUNCHER 1
ok=1
for _ in $(seq 1 60); do
  sleep 2
  adb logcat -d > "$out/logcat.txt" || true
  if grep -q "$ready" "$out/logcat.txt"; then
    ok=0
    break
  fi
done
adb exec-out screencap -p > "$out/screen.png" || true
if [[ $ok -eq 0 ]]; then
  grep "$ready" "$out/logcat.txt" | tail -1
else
  echo "the ready line never appeared; the end of logcat:"
  grep -E 'ImperiumPhone|AndroidRuntime|FATAL|Tauri|chromium' "$out/logcat.txt" | tail -60
fi
exit $ok

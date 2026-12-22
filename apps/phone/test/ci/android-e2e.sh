#!/usr/bin/env bash
# android-e2e.sh <e2e-apk> <harness> <out-dir>: the app on the running emulator pairs with the test
# harness on this machine over pinned TLS and approves the request it queued. The exit status is the
# harness's: 0 only when the approval was answered with yes through its phone listener. The APK is a
# debug build with the `e2e` feature, which pairs from a file this script puts in its private folder.
# Run by the phone workflow's android-e2e job, never needed on a development machine.
set -uo pipefail
apk="$1"
harness="$2"
out="$3"
app_id=io.github.densetsu152637.imperium.phone
uri_name=imperium-phone-e2e-uri
port=9443
mkdir -p "$out"
uri=$(mktemp -d)/pairing-uri
adb wait-for-device
adb install -r "$apk" || exit 1
adb logcat -c
# The emulator reaches this machine's loopback address as 10.0.2.2. The URI holds the one-time code,
# so it stays out of the log.
"$harness" --bind "127.0.0.1:$port" --host 10.0.2.2 --uri-file "$uri" --timeout 110 \
  > /dev/null 2> "$out/harness.txt" &
harness_pid=$!
for _ in $(seq 1 60); do
  [[ -s "$uri" ]] && break
  kill -0 "$harness_pid" 2> /dev/null || break
  sleep 1
done
if [[ ! -s "$uri" ]]; then
  echo "the harness gave no pairing URI:"
  cat "$out/harness.txt"
  kill "$harness_pid" 2> /dev/null
  exit 1
fi
# One argument string, so the device's shell parses it and not this one.
if ! adb shell "run-as $app_id sh -c 'umask 077; cat > $uri_name'" < "$uri"; then
  echo "the pairing URI could not be handed to the app"
  kill "$harness_pid" 2> /dev/null
  exit 1
fi
rm -f "$uri"
adb shell monkey -p "$app_id" -c android.intent.category.LAUNCHER 1
wait "$harness_pid"
status=$?
adb logcat -d > "$out/logcat.txt" || true
adb exec-out screencap -p > "$out/screen.png" || true
cat "$out/harness.txt"
grep IMPERIUM_PHONE "$out/logcat.txt" | tail -5
if [[ $status -ne 0 ]]; then
  echo "the harness ended with $status (1 denied, 2 timed out, 3 failed); the end of logcat:"
  grep -E 'ImperiumPhone|AndroidRuntime|FATAL|Tauri|chromium' "$out/logcat.txt" | tail -60
fi
exit $status

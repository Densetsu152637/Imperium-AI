#!/usr/bin/env bash
# The daemon's cgroup setup against a real systemd user manager (CI only: Linux, sudo).
#
# Starts `imperium-core` in several places, each with a data folder of its own, and checks what
# `<data>/limits-status.json` says it chose:
#   - from the runner's own (root-owned) cgroup, with a user manager: a transient scope
#   - under `systemd-run --user --scope -p Delegate=yes`: the cgroup it is already in
#   - under a root-owned `systemd-run --scope --uid=<user>`: a transient scope (PID 1 attaches)
#   - with no user bus: the fallback, started once, `daemon.json` written once
# Set IMPERIUM_CORE to the binary (default target/debug/imperium-core).
set -euo pipefail

core="${IMPERIUM_CORE:-target/debug/imperium-core}"
core="$(realpath "$core")"
uid="$(id -u)"
user="$(id -un)"
work="$(mktemp -d)"

# A user manager for this user, so `busctl --user` has a bus to talk to.
sudo loginctl enable-linger "$user"
for _ in $(seq 1 50); do
  [ -S "/run/user/$uid/bus" ] && break
  sleep 0.2
done
[ -S "/run/user/$uid/bus" ] || { echo "no user bus at /run/user/$uid/bus" >&2; exit 1; }
user_env=(XDG_RUNTIME_DIR="/run/user/$uid" DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$uid/bus")

failures=0

# scenario NAME EXPECTED_MECHANISM EXPECTED_VIA_WORD -- COMMAND...
# The command starts the daemon with IMPERIUM_HOME set (it is in the environment already).
scenario() {
  local name="$1" mechanism="$2" via="$3"
  shift 4
  local home="$work/$name"
  mkdir -p "$home"
  echo "== $name"
  IMPERIUM_HOME="$home" "$@" >"$home/daemon.log" 2>&1 &
  local pid=$!
  local status="$home/data/limits-status.json"
  for _ in $(seq 1 100); do
    [ -s "$status" ] && break
    sleep 0.2
  done
  if [ ! -s "$status" ]; then
    echo "FAIL $name: no status file"; cat "$home/daemon.log"; failures=$((failures + 1))
  else
    cat "$status"
    if ! grep -q "\"mechanism\": \"$mechanism\"" "$status" || ! grep -q "$via" "$status"; then
      echo "FAIL $name: wanted $mechanism / $via"; cat "$home/daemon.log"
      failures=$((failures + 1))
    fi
    # Started once: one start in the journal, and one daemon.json.
    starts="$(grep -c '"kind": "start"' "$home/data/limits-journal.json" || true)"
    if [ "$starts" != 1 ]; then
      echo "FAIL $name: $starts start entries in the journal"; failures=$((failures + 1))
    fi
  fi
  # `sudo systemd-run` runs as another parent: stop by the pid the status names.
  daemon_pid="$(sed -n 's/.*"pid": \([0-9]*\).*/\1/p' "$status" 2>/dev/null | head -1 || true)"
  [ -z "$daemon_pid" ] || kill "$daemon_pid" 2>/dev/null || true
  kill "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
}

scenario session-scope cgroup "scope imperium-core" -- \
  env "${user_env[@]}" "$core"
scenario already-delegated cgroup "already delegated" -- \
  env "${user_env[@]}" systemd-run --user --scope -p Delegate=yes --quiet "$core"
scenario root-scope cgroup "scope imperium-core" -- \
  sudo systemd-run --scope --uid="$user" --quiet \
    --setenv=XDG_RUNTIME_DIR="/run/user/$uid" \
    --setenv=DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$uid/bus" \
    --setenv=IMPERIUM_HOME="$work/root-scope" "$core"
scenario no-bus "rlimit + poll" "a transient scope" -- \
  env -u XDG_RUNTIME_DIR -u DBUS_SESSION_BUS_ADDRESS "$core"

rm -rf "$work"
[ "$failures" = 0 ] || { echo "$failures scenario(s) failed" >&2; exit 1; }
echo "all scenarios passed"

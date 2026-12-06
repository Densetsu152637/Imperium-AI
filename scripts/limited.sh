#!/usr/bin/env bash
# Runs a command in a cap unit (a Job Object on Windows, a cgroup or rlimits and a poll on Linux,
# a poll on macOS), so a runaway test is stopped instead of taking the machine down.
#
# Usage: limited.sh MEMORY [PROCESSES] -- COMMAND ARGS...
#   MEMORY     MiB, 0 for no cap, or auto:PERCENT:MAX_MIB for PERCENT of this machine's RAM, at
#              most MAX_MIB (auto:50:32768 is half of RAM, at most 32 GiB).
#   PROCESSES  most processes in the unit (Windows and macOS count processes; Linux counts tasks,
#              sixteen to a process).
#
# The unit is the one `imperium-core limit` makes, built here as the small `imperium-limit`
# binary so nothing else needs compiling. Without cargo the command runs uncapped, and says so.
set -euo pipefail

repo="$(cd "$(dirname "$0")/.." && pwd)"

physical_mb() {
  case "$(uname -s)" in
    Linux) awk '/^MemTotal:/ { print int($2 / 1024) }' /proc/meminfo ;;
    Darwin) echo $(($(sysctl -n hw.memsize) / 1048576)) ;;
    *) powershell.exe -NoProfile -Command \
         '[math]::Floor((Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory / 1MB)' | tr -d '\r' ;;
  esac
}

memory="${1:?usage: limited.sh MEMORY [PROCESSES] -- COMMAND ARGS...}"
shift
processes=""
if [ "${1:-}" != "--" ]; then
  processes="$1"
  shift
fi
[ "${1:-}" = "--" ] && shift
[ "$#" -gt 0 ] || { echo "limited.sh: no command" >&2; exit 2; }

case "$memory" in
  auto:*)
    IFS=: read -r _ percent most <<<"$memory"
    ram="$(physical_mb || true)"
    if [ -z "$ram" ]; then
      memory="$most"
    else
      memory=$((ram * percent / 100))
      [ "$memory" -le "$most" ] || memory="$most"
    fi
    ;;
esac

if [ "$memory" = 0 ]; then
  exec "$@"
fi
if ! command -v cargo >/dev/null 2>&1; then
  echo "limited.sh: cargo not found, so the command runs without a cap" >&2
  exec "$@"
fi

args=(--memory "$memory")
[ -z "$processes" ] || args+=(--processes "$processes")
exec cargo run --locked -q --manifest-path "$repo/Cargo.toml" -p imperium-limits \
  --bin imperium-limit -- "${args[@]}" -- "$@"

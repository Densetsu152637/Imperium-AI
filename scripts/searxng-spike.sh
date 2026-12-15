#!/usr/bin/env bash
# THROWAWAY spike for the managed local SearXNG instance (the real install replaces it with the pin
# script). It installs the candidate pin in runtimes/searxng.env with uv and
# the hashed, wheels-only lock, runs the Imperium launcher under one server against a fake engine on
# loopback, and probes it.
#
#   searxng-spike.sh lock             print a candidate runtimes/searxng/requirements.lock
#   searxng-spike.sh lock-check       fail unless the committed lock pins every requirement of the
#                                     pinned commit's requirements.txt (and the servers and build tools)
#   searxng-spike.sh run granian      install, serve under Granian, probe
#   searxng-spike.sh run waitress     the same under waitress
#
# Output: `SPIKE_CHECK <name> PASS|FAIL <detail>` and `SPIKE_RESULT key=value ...` lines, and the
# same in $GITHUB_STEP_SUMMARY when set. It never contacts a search engine: the only engine is a
# fake on 127.0.0.1.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/.." && pwd)"
# shellcheck disable=SC1091
source "$repo/runtimes/searxng.env"

winpath() { if command -v cygpath >/dev/null 2>&1; then cygpath -m "$1"; else printf '%s' "$1"; fi; }
PY="$(command -v python3 || command -v python)"
work="$(winpath "${SPIKE_DIR:-$(mktemp -d)}")"
mkdir -p "$work"
lock="$repo/runtimes/searxng/requirements.lock"
# The lock resolves only packages published before this instant, so a fresh compile reproduces it.
LOCK_EXCLUDE_NEWER="2026-12-05T12:00:00Z"
launcher="$repo/runtimes/searxng/imperium_searxng.py"

# Download the pinned commit's archive, log its digest and unpack it (no `..`, no absolute names).
fetch_source() {
  local archive="$work/searxng.tar.gz"
  curl -fsSL --retry 3 -o "$archive" \
    "https://api.github.com/repos/searxng/searxng/tarball/${SEARXNG_COMMIT}"
  "$PY" - "$archive" "$work/src" <<'PYEOF'
import hashlib, os, sys, tarfile
archive, dest = sys.argv[1:3]
# Information only: the pin is the commit, not the archive's bytes.
digest = hashlib.sha256(open(archive, "rb").read()).hexdigest()
print(f"SPIKE_RESULT archive_sha256={digest} archive_bytes={os.path.getsize(archive)} (informational)")
os.makedirs(dest, exist_ok=True)
with tarfile.open(archive) as tar:
    for member in tar.getmembers():
        parts = member.name.split("/")[1:]  # drop the archive's top folder
        if not parts or ".." in parts or os.path.isabs(member.name) or not (member.isfile() or member.isdir()):
            continue
        member.name = "/".join(parts)  # strip the top folder
        tar.extract(member, dest, filter="data")
PYEOF
}

summary() { if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then echo "$*" >> "$GITHUB_STEP_SUMMARY"; fi; }

cmd_lock() {
  fetch_source
  {
    cat "$work/src/requirements.txt"
    # SearXNG's build-time needs (its install guide pre-installs them) and the two servers.
    printf '%s\n' setuptools wheel pybind11 "granian==${GRANIAN_VERSION}" "waitress==${WAITRESS_VERSION}"
  } > "$work/requirements.in"
  uv --no-config pip compile --universal --generate-hashes --only-binary :all: \
    --python-version "$SEARXNG_PYTHON" --exclude-newer "$LOCK_EXCLUDE_NEWER" -o "$work/requirements.lock" "$work/requirements.in" >&2
  echo "----- BEGIN requirements.lock -----"
  cat "$work/requirements.lock"
  echo "----- END requirements.lock -----"
}

cmd_lock_check() {
  # Only the pinned commit's requirements.txt is needed, so fetch that file, not the archive.
  curl -fsSL --retry 3 -o "$work/requirements.txt"     "https://raw.githubusercontent.com/searxng/searxng/${SEARXNG_COMMIT}/requirements.txt"
  "$PY" - "$work/requirements.txt" "$lock" "$GRANIAN_VERSION" "$WAITRESS_VERSION" <<'PYEOF'
import re, sys
req_path, lock_path, granian, waitress = sys.argv[1:5]
def norm(n):
    return re.sub(r"[-_.]+", "-", n).lower()
wanted = {}
for line in open(req_path, encoding="utf-8"):
    line = line.split("#")[0].strip()
    if not line:
        continue
    m = re.fullmatch(r"([A-Za-z0-9._-]+)\s*==\s*([^\s;]+)", line)
    if not m:
        sys.exit(f"requirements.txt line is not an exact pin: {line!r}")
    wanted[norm(m.group(1))] = m.group(2)
wanted["granian"], wanted["waitress"] = granian, waitress
locked = {}
for line in open(lock_path, encoding="utf-8"):
    m = re.match(r"([A-Za-z0-9._-]+)==([^\s;]+)", line)
    if m:
        locked[norm(m.group(1))] = m.group(2)
bad = [f"{n}=={v} (lock has {locked.get(n, 'nothing')})" for n, v in sorted(wanted.items()) if locked.get(n) != v]
bad += [f"{n} (no pinned entry)" for n in ("setuptools", "wheel", "pybind11") if n not in locked]
if bad:
    sys.exit("the lock does not match the pinned commit:\n  " + "\n  ".join(bad))
print(f"lock covers all {len(wanted)} requirements of the pinned commit")
PYEOF
}

cmd_run() {
  local serve="$1" t0 t1 venv venv_py
  [ -f "$lock" ] || { echo "no $lock: run 'lock' and commit its output" >&2; exit 2; }
  fetch_source
  venv="$work/venv"
  t0="$("$PY" -c 'import time;print(time.time())')"
  uv --no-config venv --python "$SEARXNG_PYTHON" "$venv" >&2
  venv_py="$(command -v "$venv/Scripts/python.exe" 2>/dev/null || echo "$venv/bin/python")"
  uv --no-config pip sync --python "$venv_py" --require-hashes --only-binary :all: "$(winpath "$lock")" >&2
  uv --no-config pip install --python "$venv_py" --no-deps --no-build-isolation "$work/src" >&2
  t1="$("$PY" -c 'import time;print(time.time())')"
  "$venv_py" -I -c "import sys; print('SPIKE_RESULT python=' + sys.version.split()[0])"
  "$PY" - "$t0" "$t1" "$venv" "$work/src" <<'PYEOF'
import os, sys
t0, t1 = float(sys.argv[1]), float(sys.argv[2])
def size(p):
    return sum(os.path.getsize(os.path.join(d, f)) for d, _, fs in os.walk(p) for f in fs if os.path.isfile(os.path.join(d, f)))
print(f"SPIKE_RESULT install_s={t1 - t0:.1f} venv_mib={size(sys.argv[3]) / 2**20:.1f} src_mib={size(sys.argv[4]) / 2**20:.1f}")
PYEOF
  write_harness
  local args=(--python "$venv_py" --launcher "$(winpath "$launcher")" --work "$work" --serve "$serve")
  if [ "$(uname -s)" = Linux ] && command -v strace >/dev/null 2>&1; then args+=(--strace); fi
  rc=0
  "$venv_py" -I "$work/harness.py" "${args[@]}" || rc=$?
  if [ "$serve" = granian ]; then
    # Which mechanism lets a spawned worker import the launcher under -I: `working_dir`, or the
    # launcher's own sys.path insert (the workers' import without `working_dir`).
    "$venv_py" -I "$work/harness.py" "${args[@]}" --quick --no-working-dir || rc=$?
  fi
  exit "$rc"
}

write_harness() {
  cp "$here/searxng_spike_harness.py" "$work/harness.py"
}

case "${1:-}" in
  lock) cmd_lock ;;
  lock-check) cmd_lock_check ;;
  run) cmd_run "${2:?granian or waitress}" ;;
  *) echo "usage: $0 lock | lock-check | run granian|waitress" >&2; exit 2 ;;
esac

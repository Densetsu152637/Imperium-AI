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
  cat > "$work/harness.py" <<'PYEOF'
import argparse, http.client, json, os, re, secrets, signal, socket, subprocess, sys, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

ap = argparse.ArgumentParser()
ap.add_argument("--python", required=True)
ap.add_argument("--launcher", required=True)
ap.add_argument("--work", required=True)
ap.add_argument("--serve", required=True)
ap.add_argument("--strace", action="store_true")
ap.add_argument("--quick", action="store_true")
ap.add_argument("--no-working-dir", action="store_true")
args = ap.parse_args()
label = args.serve + ("-nowd" if args.no_working_dir else "")
results = []


def check(name, ok, detail=""):
    results.append(ok)
    line = f"SPIKE_CHECK {label} {time.strftime('%H:%M:%S', time.gmtime())}Z {name} {'PASS' if ok else 'FAIL'} {detail}"
    print(line, flush=True)
    summary(line)


def summary(line):
    path = os.environ.get("GITHUB_STEP_SUMMARY")
    if path:
        with open(path, "a", encoding="utf-8") as fh:
            fh.write(line + "\n\n")


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Fake(BaseHTTPRequestHandler):
    def do_GET(self):
        url = urlparse(self.path)
        q = parse_qs(url.query).get("q", [""])[0]
        if url.path == "/429":
            self.send_response(429)
            self.end_headers()
            return
        if url.path == "/403":
            self.send_response(403)
            self.end_headers()
            return
        body = json.dumps({"results": [{"title": f"Fake result for {q}", "url": "http://fake.example/1", "content": "canned"}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):
        pass


fake_port = free_port()
fake = ThreadingHTTPServer(("127.0.0.1", fake_port), Fake)
threading.Thread(target=fake.serve_forever, daemon=True).start()

port = free_port()
run = os.path.join(args.work, "run-" + label)
os.makedirs(run, exist_ok=True)
settings = os.path.join(run, "settings.yml")


def engine(name, path):
    return f"""  - name: {name}
    engine: json_engine
    shortcut: {name[-3:]}
    categories: general
    enable_http: true
    disabled: false
    timeout: 5.0
    search_url: http://127.0.0.1:{fake_port}/{path}?q={{query}}
    results_query: results
    url_query: url
    title_query: title
    content_query: content
"""


with open(settings, "w", encoding="utf-8") as fh:
    fh.write(f"""use_default_settings:
  engines:
    keep_only: [imperiumfake]
general:
  debug: false
  enable_metrics: false
server:
  bind_address: "127.0.0.1"
  port: {port}
  limiter: false
  public_instance: false
  image_proxy: false
  method: GET
search:
  safe_search: 0
  autocomplete: ""
  favicon_resolver: ""
  formats: [json]
valkey:
  url: false
# `plugins` replaces upstream's whole default list. The default tracker_url_remover plugin fetches
# ClearURLs rules from cdn.jsdelivr.net when it initialises (once, then cached), so no plugin is
# loaded: the instance only ever contacts the engines that are on.
plugins: {{}}
outgoing:
  request_timeout: 5.0
  max_request_timeout: 8.0
engines:
{engine("imperiumfake", "ok")}{engine("imperiumfake429", "429")}{engine("imperiumfake403", "403")}""")

token = secrets.token_hex(32)
env = {k: os.environ[k] for k in ("PATH", "SYSTEMROOT", "TEMP", "TMP", "HOME", "USERPROFILE", "LOCALAPPDATA", "APPDATA") if k in os.environ}
env.update(SEARXNG_SETTINGS_PATH=settings, SEARXNG_SECRET=secrets.token_hex(32), IMPERIUM_SEARCH_TOKEN=token)
if args.no_working_dir:
    env["IMPERIUM_SPIKE_NO_WORKING_DIR"] = "1"
cmd = [args.python, "-I", args.launcher, "--serve", args.serve, "--port", str(port), "--imperium-launch", secrets.token_hex(8)]
strace_log = os.path.join(run, "strace.txt")
if args.strace:
    cmd = ["strace", "-f", "-qq", "-tt", "-s", "400", "-e", "trace=connect,sendto,sendmsg,sendmmsg", "-o", strace_log] + cmd
log_path = os.path.join(run, "searxng.log")
log = open(log_path, "wb")
posix = os.name == "posix"
proc = subprocess.Popen(cmd, env=env, cwd=run, stdout=log, stderr=subprocess.STDOUT, start_new_session=posix)


def stop():
    if proc.poll() is None:
        if posix:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        else:
            subprocess.run(["taskkill", "/T", "/F", "/PID", str(proc.pid)], capture_output=True)
    try:
        proc.wait(timeout=20)
    except subprocess.TimeoutExpired:
        pass
    log.close()
    fake.shutdown()


def tail():
    with open(log_path, "rb") as fh:
        return fh.read()[-6000:].decode("utf-8", "replace")


def req(path, host=None, headers=None, tok=True, method="GET"):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=20)
    conn.putrequest(method, path, skip_host=True, skip_accept_encoding=True)
    conn.putheader("Host", host if host is not None else f"127.0.0.1:{port}")
    if tok is True:
        conn.putheader("X-Imperium-Search-Token", token)
    elif tok:
        conn.putheader("X-Imperium-Search-Token", tok)
    for k, v in (headers or {}).items():
        conn.putheader(k, v)
    conn.endheaders()
    resp = conn.getresponse()
    body = resp.read()
    conn.close()
    return resp.status, body


def listeners():
    if sys.platform.startswith("linux"):
        out = subprocess.run(["ss", "-H", "-ltn"], capture_output=True, text=True).stdout
    elif sys.platform == "darwin":
        out = subprocess.run(["netstat", "-an", "-p", "tcp"], capture_output=True, text=True).stdout
    else:
        out = subprocess.run(["netstat", "-an", "-p", "tcp"], capture_output=True, text=True).stdout
    found = []
    for line in out.splitlines():
        if "LISTEN" not in line.upper():
            continue
        for tok in line.split():
            m = re.fullmatch(r"(.+)[.:]" + str(port), tok)
            if m:
                found.append(m.group(1))
                break
    return found


try:
    t0 = time.time()
    healthy = False
    while time.time() - t0 < 150:
        if proc.poll() is not None:
            break
        try:
            status, _ = req("/healthz")
            if status == 200:
                healthy = True
                break
        except OSError:
            pass
        time.sleep(0.25)
    start_s = time.time() - t0
    check("healthz", healthy, f"start_s={start_s:.1f}")
    print(f"SPIKE_RESULT {label} start_s={start_s:.1f}", flush=True)
    summary(f"SPIKE_RESULT {label} start_s={start_s:.1f}")
    if not healthy:
        print("---- launcher log tail ----\n" + tail(), flush=True)
        sys.exit(1)

    status, body = req("/search?q=imperium&format=json")
    data = json.loads(body) if status == 200 else {}
    urls = [r.get("url") for r in data.get("results", [])]
    check("search-results", status == 200 and "http://fake.example/1" in urls, f"status={status} results={len(urls)}")
    if not args.quick:
        unresp = [e[0] if isinstance(e, list) else e for e in data.get("unresponsive_engines", [])]
        check("unresponsive-429-403", "imperiumfake429" in unresp and "imperiumfake403" in unresp, f"unresponsive={unresp}")
        status, body = req("/imperium/suspensions")
        susp = json.loads(body) if status == 200 else {}
        check("suspensions", status == 200 and "imperiumfake429" in susp and susp["imperiumfake429"]["remaining_s"] > 0, f"status={status} body={body[:300]!r}")
        status, body = req("/config")
        cfg = json.loads(body) if status == 200 else {}
        names = sorted(e["name"] for e in cfg.get("engines", []))
        check("config", status == 200, f"status={status}")
        plugins = sorted(p["name"] for p in cfg.get("plugins", []))
        check("no-plugins-loaded", plugins == [], f"plugins={plugins}")
        check("only-fake-engines-loaded", names == ["imperiumfake", "imperiumfake403", "imperiumfake429"], f"engines={names}")
        check("image-404", req("/image/x")[0] == 404 and req("/preferences")[0] == 404 and req("/stats")[0] == 404)
        check("wrong-token-401", req("/search?q=a&format=json", tok="wrong")[0] == 401)
        check("no-token-401", req("/search?q=a&format=json", tok=False)[0] == 401)
        check("wrong-host-403", req("/search?q=a&format=json", host="evil.example")[0] == 403)
        check("origin-403", req("/search?q=a&format=json", headers={"Origin": "http://evil.example"})[0] == 403)
        check("sec-fetch-site-403", req("/search?q=a&format=json", headers={"Sec-Fetch-Site": "cross-site"})[0] == 403)
        check("post-404", req("/search?q=a&format=json", method="POST")[0] == 404)
        bound = listeners()
        check("listener-loopback-only", bool(bound) and all(a == "127.0.0.1" for a in bound), f"listeners={bound}")
        lan = None
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            try:
                s.connect(("192.0.2.1", 9))
                lan = s.getsockname()[0]
            except OSError:
                pass
        if lan and not lan.startswith("127."):
            try:
                socket.create_connection((lan, port), timeout=3).close()
                reachable = True
            except OSError:
                reachable = False
            check("lan-unreachable", not reachable, f"lan={lan}")
        else:
            print("SPIKE_CHECK", label, "lan-unreachable SKIP no LAN address", flush=True)
finally:
    stop()
    if args.strace:
        traced = os.path.exists(strace_log) and os.path.getsize(strace_log) > 0
        check("egress-trace", traced, f"strace log {'present' if traced else 'missing or empty'}")
    if args.strace and os.path.exists(strace_log):
        # Egress is any connect or send to a non-loopback address, and any connect to port 53 (a lookup,
        # even through the local 127.0.0.53 stub, names a host and reaches a resolver).
        far = set()
        evidence = []
        flagged = set()  # (pid, fd) of sockets connected to a flagged destination
        for line in open(strace_log, errors="replace"):
            if "AF_UNIX" in line:
                continue
            head = re.match(r"(\d+)\s+[\d:.]+\s+(\w+)\((\d+),", line)
            if head and head.group(2) in ("sendto", "sendmsg", "sendmmsg") and "inet_addr" not in line and "inet_pton" not in line:
                # A send on a connected socket names no address: keep it (a DNS query's payload names
                # the host) only when that socket was connected to a flagged destination.
                if (head.group(1), head.group(3)) in flagged:
                    evidence.append(line.strip()[:700])
                continue
            port = re.search(r"sin6?_port=htons\((\d+)\)", line)
            for m in re.finditer(r'inet_addr\("([^"]+)"\)|inet_pton\(AF_INET6, "([^"]+)"', line):
                a = m.group(1) or m.group(2)
                dns = bool(port) and port.group(1) == "53"
                if dns or not (a.startswith("127.") or a in ("::1", "0.0.0.0", "::")):
                    far.add(f"{a}:{port.group(1) if port else '?'}")
                    evidence.append(line.strip()[:420])
                    if head and head.group(2) == "connect":
                        flagged.add((head.group(1), head.group(3)))
        check("egress-none", not far, f"destinations={sorted(far)}")
        for line in evidence[:60]:
            print("SPIKE_EGRESS", label, line, flush=True)
        if far:
            print("---- launcher log (egress) ----\n" + tail(), flush=True)

ok = all(results)
line = f"SPIKE_RESULT {label} passed={str(ok).lower()}"
print(line, flush=True)
summary(line)
sys.exit(0 if ok else 1)
PYEOF
}

case "${1:-}" in
  lock) cmd_lock ;;
  lock-check) cmd_lock_check ;;
  run) cmd_run "${2:?granian or waitress}" ;;
  *) echo "usage: $0 lock | lock-check | run granian|waitress" >&2; exit 2 ;;
esac

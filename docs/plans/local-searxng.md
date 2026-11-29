# Plan: local web search through SearXNG

Revision: 2026-11-29, revision 5, written against `experimental` at `16265aff` (last updated).
Revision 5 records the user's decisions ([decided](#decided-2026-11-29)), including that the search provider stays swappable. Revision 4 made two corrections from review round 3: `-I` and the launcher's `sys.path`
insert, and the launcher refresh from the running binary (D2, D4). Revision 3 fixed the delta
review's two waitress-mode defects and added its three improvements; see
[revision 3 changes](#revision-3-changes). Revision 2 folded in the plan-gate critic's
findings ([revision 2 changes](#revision-2-changes)). Revision 1 was `ebef150a`, revision 2
`5f896bf7`, revision 3 `833eb5a3`, revision 4 `4a720b80`.
Status: planned; no stage started. Roadmap [item 70](../12-roadmap.md#next-in-order).

**User decision (2026-11-29, settled).** "Yeah let's get searxng locally. I do not want any
servers for web search, it should be hosted solely off the users computer". So:

- Imperium installs a SearXNG instance only with the user's explicit consent, never as an agent
  action. Every extension or software install needs the user's explicit approval, each time.
- The instance runs on the user's computer, bound to loopback only.
- `web_search` defaults to it (`web.search = "local"`).
- No hosted search service is used by default: no Imperium server, no search API, no public
  SearXNG instance.
- SearXNG itself sends each query from the user's machine, from the user's IP address, directly
  to the upstream engines that are on (DuckDuckGo, Wikipedia, Bing, Google, Brave and so on).
  That is how a metasearch engine works. The app and the docs say so before the install and in
  Settings, Web.

## Goals

Each goal is boolean, with the check that decides it. "CI" is this repository's CI on the pull
request. "searxng-live" is the workflow that [stage 2](#stage-2-managed-install-pins-and-the-native-launcher) adds. It installs
the pinned SearXNG and searches a fake engine on Linux, macOS and Windows, and it never contacts
a real search engine.

1. Nothing about SearXNG is downloaded or installed unless the user approves it. That approval
   comes from the desktop app's button or the user's own `imperium search local install`, after
   a prompt that shows every source, size and digest. An agent's attempt is refused or asks the
   person through the safety floor. Check: CI tests for the RPC refusal, the floor rule and the
   file-tool refusal.
2. What is installed is exactly the SearXNG commit pinned in `runtimes/searxng.env`, with its
   source archive's SHA-256, and Python packages that match the hashes in
   `runtimes/searxng/requirements.lock`. A mismatch installs nothing. Check: CI tests with a fake
   runner and fake downloads; searxng-live installs for real on three OSes.
3. The instance listens only on `127.0.0.1`. It answers only requests that carry the daemon's
   launch token and the exact loopback `Host`, and only `/healthz`, `/search` (JSON), `/config`
   and the launcher's `/imperium/suspensions`. The token is sent only after the listener is
   proved to belong to the launched process. Check: searxng-live probes `0.0.0.0`/LAN
   reachability, a wrong token, a wrong `Host`, an `Origin` header and `/image`, and each is
   refused. A CI test with an impostor on the port gets no token.
4. With `web.search = "local"` and the instance installed, `web_search` starts it on demand and
   returns its results. With it not installed, `web_search` tells the agent to ask the user to
   install it and installs nothing. Check: CI tests over a fake SearXNG.
5. An engine that is blocked, rate-limited or CAPTCHA-walled is reported by name and reason. When
   every engine fails that way, the local provider counts as blocked, so the user's own fallbacks
   (if any) are tried. Check: CI tests over a fake SearXNG; searxng-live with a fake engine
   answering 429 and 403.
6. No hosted provider is on by default, and existing provider settings are never changed without
   the user. Check: CI config tests for defaults and migration.

## Decisions

### D1. How SearXNG runs on Windows, macOS and Linux

**Facts (checked on SearXNG `master` at
[`8fb6347d`](https://github.com/searxng/searxng/tree/8fb6347d17ae3de8feea4aca9c140f3f06deac55),
2026-11-29):**

- SearXNG publishes no releases and no tags: the GitHub API lists none. It is installed from the
  git source with pip into a virtualenv
  ([step-by-step install](https://docs.searxng.org/admin/installation-searxng.html)), and needs
  Python 3.10 or newer (`setup.py`, `python_requires=">=3.10"`).
- Its dependencies are pinned exactly in `requirements.txt`. They are Flask, lxml, msgspec,
  PyYAML, `curl_cffi`, `valkey` and others, and each compiled one ships Windows, macOS and Linux
  wheels on PyPI (checked for `curl-cffi`, `lxml`, `msgspec`, `pyyaml` and `granian`).
- Upstream documents no Windows install. One concrete blocker exists at this commit:
  `searx/webapp.py` imports `searx.valkeydb` (line 117), which runs `import pwd` at module level
  ([`valkeydb.py` line 22](https://github.com/searxng/searxng/blob/8fb6347d17ae3de8feea4aca9c140f3f06deac55/searx/valkeydb.py#L22)).
  `pwd` does not exist on Windows, so a plain native start fails on import. `pwd.getpwuid` is
  used only when a Valkey connection fails, so with Valkey off it is never called.
- Upstream says the Granian server "will be the future replacement" for uWSGI and is officially
  supported only in the container
  ([Granian](https://github.com/searxng/searxng/blob/8fb6347d17ae3de8feea4aca9c140f3f06deac55/docs/admin/installation-granian.rst)).
  `python -m searx.webapp` runs Flask's development server, which upstream says is not for
  production.

**Decision: a managed Python virtual environment made with `uv`, run natively on all three
OSes. On Windows, Imperium's own launcher stands in a stub `pwd` module. The server falls back
in one fixed order: Granian, then waitress, then (Windows only) WSL2 mode. A container is not
part of this plan.**

- `uv venv --python <pinned>` under `<data>/runtimes/searxng/<commit12>/venv`, then the hashed
  lock (D2). This is the same tool and folder pattern as the managed vLLM environment
  ([04](../04-models-and-routing.md#runtimes), `crates/imperium-local/src/vllm_env.rs`).
- On Windows the launcher puts a stub `pwd` module in `sys.modules` before it imports
  `searx.webapp`. The stub raises if called, so the import works and any real use fails loudly.
- **The fallback order, decided per pin by its smoke test on each OS, and recorded in
  `managed.json`:**
  Both servers are started by Imperium's launcher script, never by a server's own command line
  (D4). The launcher is `imperium_searxng.py` (D7). It wraps `searx.webapp:app` and modifies no
  SearXNG file.
  1. **Granian** (pinned in the lock), with one worker and the WSGI interface. Granian is
     upstream's chosen future server. The launcher (`--serve granian`) starts it through
     Granian's Python API, roughly
     `Granian("imperium_searxng:app", address="127.0.0.1", port=<p>, interface="wsgi", workers=1,
     blocking_threads=4, working_dir=<the launcher's own folder>).serve()`. With `working_dir`
     set, Granian's workers can import the target even where they are spawned rather than
     forked (Windows). Stage 1 confirms the API's signature at the pinned Granian version.
  2. **waitress** (pinned in the lock), a pure-Python WSGI server that runs on Windows. It is
     used when Granian fails the smoke test on that OS. The launcher (`--serve waitress`) serves
     the same wrapped app with `waitress.serve(app, host="127.0.0.1", port=<p>, threads=4)`.
  3. **WSL2 mode** (Windows only), when the native launcher fails under both servers, for
     example after another POSIX-only import. It is the same environment inside a WSL2
     distribution, through the `crate::wsl` helpers that vLLM's `--wsl` mode uses, bound to
     `127.0.0.1` in the distro and reached through WSL's localhost forwarding. Its lifecycle,
     cap, owner check and sweep differ from native, so they are defined in
     [stage 2b](#stage-2b-wsl2-mode-only-if-stage-1-or-a-pin-needs-it), which is built only if a
     pin needs it. Imperium never installs WSL itself. Installing WSL (`wsl --install`, an
     administrator change) is a separate install that needs its own consent. The offer shows the
     command and what it changes, and the user runs it.
- Stage 1 proves Granian and waitress on a Windows runner.
- Upstream fix: making the `pwd` import lazy is a one-line change that would remove the stub.
  The user approved filing it upstream ([decided](#decided-2026-11-29), 5). Root files it as a
  separate action, outside this plan's stages. The plan works without it.

Rejected:

| Option | Why not |
| --- | --- |
| Container (Docker or Podman, `ghcr.io/searxng/searxng`) | Needs Docker Desktop or Podman installed and running: a second, large install (WSL2 underneath on Windows), with Docker Desktop's licence terms for larger organisations. Offered later as an opt-in mode for users who already run containers ([revisit](#risks)). |
| WSL2 as the Windows default | It needs WSL installed (an administrator change) and a distro, adds the distro's filesystem and localhost forwarding to the trust story, and is slower to start. It stays the fallback. |
| Windows embeddable Python | Windows only (a third code path), with no `venv` or `ensurepip` out of the box. `uv` already gives a verified Python on every OS. |
| Bundling SearXNG (and Python) in Imperium's installer | Every user downloads it whether or not they consent. It also makes Imperium a distributor of AGPL-3.0 code with its source-offer duties, and ties SearXNG updates to installer builds. |
| `pip install git+https://…@<sha>` | Needs `git` on the user's PATH (often missing on Windows), and its integrity rests on git's SHA-1 object ids rather than a SHA-256 pinned here. |
| Flask's dev server (`python -m searx.webapp`) | Upstream calls it unfit for production. waitress is the pure-Python fallback instead. |

### D2. What is installed, from where, and how it is verified

Pins, in `runtimes/searxng.env` (read with `include_str!` like `runtimes/vllm.env`):

```sh
SEARXNG_COMMIT=<40-hex commit on searxng/searxng master>
SEARXNG_ARCHIVE_SHA256=<sha256 of the GitHub tarball of that commit>
SEARXNG_PYTHON=3.12
UV_MIN_VERSION=<oldest uv accepted from PATH>
UV_VERSION=<uv release Imperium downloads when PATH has none>
UV_SHA256_x86_64-pc-windows-msvc=<sha256 from astral's .sha256 file for that asset>
UV_SHA256_aarch64-pc-windows-msvc=<...>
UV_SHA256_x86_64-apple-darwin=<...>
UV_SHA256_aarch64-apple-darwin=<...>
UV_SHA256_x86_64-unknown-linux-gnu=<...>
UV_SHA256_aarch64-unknown-linux-gnu=<...>
```

plus `runtimes/searxng/requirements.lock`. That lock is made by
`uv pip compile --universal --generate-hashes --only-binary :all:` from SearXNG's
`requirements.txt` at the pinned commit, plus Granian, waitress and SearXNG's build-time needs
(`setuptools`, `wheel`, `pyyaml`, `msgspec`, `typing-extensions`, `pybind11`, as its install
guide pre-installs). It covers all three OSes. Because of `--only-binary :all:`, every locked
package is a wheel: no package's build script runs at install. The pin script fails if any
package lacks a wheel for one of the six targets above. SearXNG's own source is the one
exception (step 3).

The install, which runs only in the daemon and only for the user's own call (D7):

1. **uv.** `uv` on PATH is used when `uv --version` is at least `UV_MIN_VERSION`. Otherwise the
   prompt also lists `astral-sh/uv` release `UV_VERSION` for this platform. It is downloaded
   through the GitHub API asset URL, as llama.cpp assets are
   ([04](../04-models-and-routing.md#runtimes), `runtime_release.rs`), into
   `<data>/runtimes/uv/<version>/`. It must match **both** `UV_SHA256_<target>` pinned in
   `runtimes/searxng.env` and GitHub's published `digest`. The pin script writes
   `UV_SHA256_<target>` from astral's own `<asset>.sha256` release files. So a release asset
   replaced after the pin fails, and a mismatch between the two sources fails.
2. **Source.** `https://api.github.com/repos/searxng/searxng/tarball/<SEARXNG_COMMIT>` is checked
   against `SEARXNG_ARCHIVE_SHA256` and unpacked under the llama.cpp extraction rules (no `..`,
   no absolute names, no devices, bounded size and entry count) into `<commit12>/src`. The
   launcher `runtimes/searxng/imperium_searxng.py`, embedded in the Imperium binary, is written
   to `<commit12>/imperium_searxng.py`, and its SHA-256 is recorded in `managed.json`.
   **Before each launch**, the daemon compares that file against the launcher embedded in the
   *running* Imperium binary, not against the hash recorded at install. On a mismatch, it
   rewrites `<commit12>/imperium_searxng.py` from the embedded copy and updates the hash in
   `managed.json`, then launches. A mismatch means an Imperium update changed the launcher, or
   the file was altered. The launcher is Imperium's own code, so this needs no download and no
   new consent. The rewrite goes through a temporary file and a rename, so it is never half
   written.
3. **Python and packages.** `uv --no-config venv --python 3.12 <commit12>/venv` (uv may download
   a Python build, which it verifies against checksums in its own download metadata; the prompt
   says so), then
   `uv --no-config pip sync --require-hashes --only-binary :all: requirements.lock`, then
   `uv --no-config pip install --no-deps --no-build-isolation <commit12>/src`. The last command
   builds SearXNG's own source, which the archive digest already covers, with the locked build
   tools.
   - `--no-config` keeps a user `uv.toml` from changing the index.
   - `--require-hashes` pins the bytes of every locked package. It does not cover the Python
     interpreter uv downloads, nor what uv does under the environment it inherits.
   - **The install commands get an environment allowlist, not the inherited environment.**
     This differs from today's `vllm_env.rs` (line 24), which inherits `UV_*` and `PIP_*`. The
     allowlist is `PATH`, `SYSTEMROOT`, `TEMP`/`TMP`, the home variables, the proxy variables
     (`HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`, `ALL_PROXY`, in either case) and
     `SSL_CERT_FILE`/`SSL_CERT_DIR`. Imperium sets `UV_CACHE_DIR` (under `<cache>/uv`) and
     `UV_PYTHON_INSTALL_DIR` (under `<data>/runtimes/uv/python`) itself. Every other `UV_*` and
     `PIP_*` is dropped: `UV_PYTHON_INSTALL_MIRROR`, `UV_PYPY_INSTALL_MIRROR`,
     `UV_PYTHON_DOWNLOADS_JSON_URL` (a custom downloads list carries its own checksums),
     `UV_INDEX*`, `UV_EXTRA_INDEX_URL`, `UV_FIND_LINKS`, `UV_NO_VERIFY_HASHES`,
     `UV_INSECURE_HOST`, `UV_PYTHON_PREFERENCE` and the rest. The prompt names the variables it
     dropped, never their values. A golden-list test pins the allowlist.
4. **Smoke test.** Start it (D4) with the generated settings, wait for `/healthz`, read `/config`
   and check that the enabled engines and `json` format match the settings. No query is sent.
   The smoke test tries Granian, then waitress (D1), and records the first that passes. If
   neither passes on Windows, the install fails and points to WSL2 mode, when stage 2b exists.
5. **Record.** `<data>/runtimes/searxng/managed.json` (mode, commit, digests, Python, uv used) is
   written last, so an interrupted install leaves no record. The old install, if any, stays for
   rollback (D3).

Every command runs without a shell through a `Runner`, as in `vllm_env.rs`, so tests use a fake
one. Output lines are shown with credentials masked.

The prompt lists: GitHub (SearXNG source, about 10 MiB, and uv if needed, with digests), PyPI
(`files.pythonhosted.org`, about 60 MiB, hash-locked), uv's Python download (about 30 MiB), where
it goes, and the disk use. All sizes are estimates until stage 2 measures them.

### D3. Update policy

SearXNG is a rolling project with no releases (D1), and its engines break whenever a site
changes. So updates matter, but there is no upstream digest to verify "latest" against.

**Decision: Imperium installs only the pin that ships with the running Imperium. A newer pin
arrives with an Imperium update and is offered, never applied by itself.**

- `local_search.status` reports `update_available` when the installed commit differs from the
  running Imperium's pin. This is an offline comparison: no network check, no daily poll.
- The user's *Update* button or `imperium search local update` installs the new pin side by
  side (`<data>/runtimes/searxng/<new12>/`) through D2. It smoke-tests the new install, then
  switches `active.json`, and stops and restarts the instance between queries. It keeps the one
  before for `imperium search local use --commit <old12>` (no download) and removes older ones,
  so at most two are kept. A failed smoke test changes nothing.
- **Pin bumps** are maintainer PRs made with `scripts/searxng-pin.sh` (stage 2). The script
  does the following:
  - **Ancestry.** The commit must be an ancestor of upstream `master` as it is now: the GitHub
    compare API `compare/<commit>...master` shows `ahead` or `identical`, with `behind_by` 0.
  - **Age.** Age is measured from when the commit reached `master`, never from its author or
    committer date, which can be set to anything. That time is the `merged_at` of the pull
    request the commit belongs to (`commits/<sha>/pulls`). For a commit pushed directly, it is
    the first time the pin script saw the commit on `master`, recorded in
    `runtimes/searxng/seen.txt` by each run. The commit must have been on `master` for at
    least three days.
  - **Outputs.** It computes the archive digest, regenerates the lock, `UV_SHA256_<target>`
    and `runtimes/searxng/engines.txt` / `engines-refused.txt` (D5), and runs `pip-audit`.
  - **Review material.** It writes the PR body's review section. That section has the upstream
    `old..new` diff stat, then the full diff of `searx/network/`, `searx/webapp.py`, the kept
    engines' modules (`searx/engines/<name>.py` for each name in `engines.txt`) and
    `requirements.txt`, then a checklist the reviewer signs. The checklist asks: no new
    outgoing destinations or proxying in the network layer, no new routes reachable through the
    gate, no new challenge solving in a kept engine, and no dependency added without a wheel.
  - **Gate.** The pin PR must pass searxng-live on three OSes, and a maintainer must sign that
    review note.

  Cadence: with each Imperium release, and out of band when a default engine breaks or
  upstream ships a security fix. A security fix skips only the three-day wait. Its ancestry
  check, review note and searxng-live still apply.
- Rejected: following upstream `master` at install time (no published digest, unreviewed code
  run with the user's network, and lock drift), and auto-update (against the consent rule).
- Revisit: if Imperium releases ship less often than default engines break (say, gaps of more
  than two weeks), add a pins manifest published as an Imperium GitHub release asset, checked
  against a key pinned in the app. That is still a download of a verified file, not a search
  server. The user decided pins ship only through Imperium releases
  ([decided](#decided-2026-11-29), 6), so this stays a revisit condition, not a plan.

### D4. Process lifecycle

- **Start.** On demand: the first `web_search` that reaches the `local` provider starts the
  instance (`web.local.start = "on_demand"`, the default). `with_daemon` starts it when the daemon
  starts and `local` is in the provider chain, for users who want the first search fast; with
  another provider chosen it starts nothing (stage 3's switching test covers this case). A start runs at most once at a time, and
  concurrent queries wait on it.
- **Port.** The daemon binds `127.0.0.1:0`, reads the port, releases it, and passes it to
  the server (`--host 127.0.0.1 --port <p>`), the same free-port approach `llama-server` uses.
  A bind failure (an exit with the address-in-use message in the log) retries with a new port,
  at most three times. Between the release and the child's bind, another local process could
  take the port. That squatter would answer the unauthenticated `/healthz` and then receive the
  token on the next request. So the owner check below must pass before any token-bearing
  request.
- **Owner check (before the token is ever sent).** Once `/healthz` answers, the daemon reads the
  OS socket table for the listener on `127.0.0.1:<p>` and requires that its owning process is
  the launched child or a descendant of it. A descendant is judged by walking parent pids up to
  the child, with each one's OS start time no earlier than the child's, so a reused pid does not
  count. Per OS:
  - Windows: `GetExtendedTcpTable` (`TCP_TABLE_OWNER_PID_LISTENER`) gives the owning pid.
  - Linux: the listening socket's inode in `/proc/net/tcp` is matched to the pid whose
    `/proc/<pid>/fd` links to `socket:[<inode>]`, searching only the child's tree.
  - macOS: `proc_pidinfo(PROC_PIDLISTFDS)` and `proc_pidfdinfo(PROC_PIDFDSOCKETINFO)` over the
    child's tree find the socket bound to that port.

  A listener owned by anything else, or a listener that cannot be attributed, stops the child.
  The start fails with "another program is listening on the port local search chose", and the
  token is not sent. The same check repeats after every restart. The token-bearing hop then
  goes only to that port while the child lives.
- **Launch.** Both servers start from the launcher script, run by its absolute path:
  `<venv python> -I <data>/runtimes/searxng/<commit12>/imperium_searxng.py --serve
  granian|waitress --port <p> --imperium-launch <launch-id>`.
  - The venv python is `<venv>/bin/python`, or `Scripts\python.exe` on Windows.
  - The launch id is random per launch. The launcher accepts it and otherwise ignores it.
  - The launcher is kept per commit, beside `src/` and `venv/`, and not in `run/`. It is copied
    there at install and is covered by the install's record.
  - `-I` (isolated mode) implies `-E`, `-P` and `-s`. It ignores `PYTHON*` variables, puts
    neither the working folder nor the script's folder on `sys.path`, and drops the user's site
    folder. So the launcher's first statement inserts its own folder
    (`os.path.dirname(os.path.abspath(__file__))`) at `sys.path[0]`, before it imports anything
    of its own or starts either server. Nothing else outside the venv is added.
  - The launcher then sets the server's working directory to its own folder (D1). Granian's
    spawned workers import `imperium_searxng:app` through that `working_dir`, or through the
    same `sys.path` insert in the worker; stage 1 confirms which, under `-I`. No server
    CLI sees the marker, so an option a server does not know can never fail the start.
  - The process's working folder is `<data>/runtimes/searxng/run/`, which holds `settings.yml`,
    `instance.json` and `suspensions.json`. The child runs in a cap unit of a new
  `search` class ([item 68](resource-caps.md#l6-default-caps-per-class): 1 GiB, 32 processes,
  512 Linux tasks; this revision adds the row to that plan's L6 table and the `Search` variant
  to its L1 `Class` list). The install's `uv` and pip
  commands run under the existing `command` class, like other installs (L6). The environment is
  an allowlist: `PATH`, `SYSTEMROOT`, `TEMP`/`TMP`, the home variables, the proxy and
  `SSL_CERT_*` variables, `SEARXNG_SETTINGS_PATH`, `SEARXNG_SECRET` and `IMPERIUM_SEARCH_TOKEN`
  (D7), and the daemon's spawned mark. Logs go to `<data>/logs/searxng.log`.
- **Health.** Poll `GET /healthz` (upstream returns `OK`, `webapp.py` line 621) every 250 ms, for
  up to 60 s on a first start and 20 s after. Then run the owner check, then check `/config` as
  in D2's smoke test. A start that is not healthy in time is stopped and reported with the log's
  tail.
- **Stop.** After `web.local.idle_stop_s` with no query (default 1800; `0` keeps it running), on
  daemon exit, on update or switch, and when the user turns local search off. Stopping kills the
  whole tree (Job Object on Windows, process group on Unix).
- **Crash.** An unexpected exit is restarted at the next query. Three crashes in ten minutes
  mark it `failed` (status and Settings show the log's tail) until the user restarts it or a
  setting changes.
- **Leftovers.** The settings path travels in the environment, not the command line. The
  process found by pid may also be the base interpreter rather than the venv's executable, as a
  venv `python` or uv's `granian.exe` trampoline resolves to it. So neither can identify the
  process. Instead, `run/instance.json` records, written right after the spawn:
  - the child's pid and its OS start time (Windows `GetProcessTimes` creation time, Linux
    `/proc/<pid>/stat` start time in clock ticks since boot plus the boot id, macOS
    `proc_pidinfo` `pbi_start_tvsec`/`usec`);
  - the launch id;
  - the port.

  At daemon start, a leftover from a killed daemon is stopped, with its tree, only when all of
  these hold:
  1. A process with that pid exists and has exactly that start time, so a reused pid fails.
  2. Its command line contains `--imperium-launch <launch-id>`.
  3. Its command line contains the launcher script's absolute path,
     `<data>/runtimes/searxng/<commit12>/imperium_searxng.py`. This holds for both servers,
     since both are started from the launcher.

  Anything else is left alone and the record is deleted. Nothing is stopped by name match.
  searxng-live proves the match on all three OSes, once under Granian and once under waitress.
  It kills the daemon, restarts it, and checks that the sweep stops the leftover. It also checks
  that an unrelated process survives when it carries the recorded pid's command line or has a
  different start time.
- **Settings changes** (engines, safe search, timeouts) rewrite the settings file and restart
  the instance between queries.

### D5. The settings file

The daemon generates `<data>/runtimes/searxng/run/settings.yml` from `[web.local]` at every
start. The user does not edit it, and file tools cannot write it (it is under `<data>/runtimes`).
It relies on upstream's layering
([`use_default_settings`](https://docs.searxng.org/admin/settings/settings.html)):

```yaml
use_default_settings:
  engines:
    keep_only: [duckduckgo, wikipedia, google, bing, brave]   # web.local.engines (engines.txt + engines-extra.txt)
general:
  debug: false
  enable_metrics: false
server:
  bind_address: "127.0.0.1"
  port: 0                # replaced by the chosen port
  limiter: false
  public_instance: false
  image_proxy: false
  method: GET
  # secret_key comes from SEARXNG_SECRET (D7); never written here
search:
  safe_search: 0         # web.local.safe_search: off 0, moderate 1, strict 2
  autocomplete: ""
  favicon_resolver: ""
  formats: [json]
valkey:
  url: false
outgoing:
  request_timeout: 3.0   # web.local.timeout_s
  max_request_timeout: 8.0
  useragent_suffix: ""
engines:            # each kept engine is switched on, upstream's disabled default overridden
  - name: duckduckgo
    disabled: false
  - name: google
    disabled: false
  - name: bing
    disabled: false
  - name: brave
    disabled: false
```

- **Engines.** `keep_only` is an allowlist, so an engine that upstream adds in a later pin never
  turns on by itself. `web.local.engines` defaults to the list in `runtimes/searxng/engines.txt`.
  **Decided (2026-11-29): upstream's defaults plus Google, Bing and Brave, all on by default.**
  The pin script writes `engines.txt` as the general-category engines upstream enables by
  default at the pin, minus any engine that solves a challenge. At `8fb6347d` that includes
  DuckDuckGo and Wikipedia. `runtimes/searxng/engines-extra.txt` adds `google`, `bing` and
  `brave`, which upstream disables by default (as it does Qwant). The default
  `web.local.engines` is the union of the two files, and the generator writes `disabled: false`
  for every kept engine so upstream's default does not switch the extras off. If a later pin
  renames one of the extras, makes it inactive, or finds that its module uses the challenge
  solver, the pin script fails and the reviewer decides; it never drops it silently. Settings,
  Web lists every general-category engine of the pin as a checkbox, and the user can turn any
  off.
- **Higher bot-wall risk, by the user's choice.** Upstream leaves Google, Bing and Brave off,
  and they are the engines most likely to wall searches from a home address: Google's
  `/sorry/` page raises `SearxEngineCaptchaException` (`searx/engines/google.py`, line 251).
  The suspension logic below handles this. A walled engine is suspended for upstream's time,
  persisted across restarts, and left out of `keep_only` until it expires, so it costs one
  failed search, not one per search. The remaining engines keep answering, and D9 reports
  which one was walled. Imperium never retries it sooner.
- **Challenge-solving engines are never enabled.** Upstream has engines that solve a
  proof-of-work CAPTCHA for themselves: `searx/utils.py` has an Anubis solver used by `ayo`,
  `startpage`, `unsplash` and `archlinux`, and `ayo` and `startpage` are marked inactive
  "behind Anubis CAPTCHA". Imperium never gets past bot protection
  ([05](../05-tools-and-isolation.md#blocked-pages-and-search-fallbacks-implemented)), so the pin
  script lists every engine whose module uses the solver in `runtimes/searxng/engines-refused.txt`.
  `config.set` refuses those names in `web.local.engines`, and the generated file never
  contains them.
- **Safe search.** `web.local.safe_search` = `off` (default), `moderate` or `strict`. `off`
  matches upstream's default and what today's `searxng` provider gets, since it sends no
  `safesearch` parameter. Decided (2026-11-29): `off` by default.
- **Limiter and bot detection: off.** Upstream's limiter rate-limits and blocks clients *of the
  instance*, needs a Valkey database, and reads client addresses from `X-Forwarded-For`
  ([limiter](https://docs.searxng.org/admin/searx.limiter.html)). It protects a public instance
  from bots. Here the only client is the daemon on loopback, behind a token (D7), so the limiter
  would add a Valkey server and guard nothing. Imperium paces queries itself instead:
  `web.local.max_per_minute` (default 20) is a token bucket in the provider. Past it,
  `web_search` waits up to 5 s, then answers that local search is pacing queries. Upstream's own
  engine suspension (below) handles engines that push back.
- **Engine suspension** keeps upstream's durations
  ([`suspended_times`](https://docs.searxng.org/admin/settings/settings_search.html)): a CAPTCHA
  suspends an engine for 24 h, a Google reCAPTCHA for 7 days, a Cloudflare CAPTCHA for 15 days,
  a 429 for 1 h, and an access denial for 24 h. Imperium reports these (D9) and never shortens
  them to retry sooner.
- **Suspensions survive restarts, because Imperium keeps them.** With Valkey off, upstream
  holds `SuspendedStatus` only in process memory
  ([`searx/search/processors/abstract.py`, lines 82 to 112](https://github.com/searxng/searxng/blob/8fb6347d17ae3de8feea4aca9c140f3f06deac55/searx/search/processors/abstract.py#L82-L112)).
  An idle stop, a settings change, an update or a crash would otherwise wipe every suspension,
  and the next search would hit a walled engine again. So:
  - **The record.** The daemon keeps `<data>/runtimes/searxng/run/suspensions.json`, with one
    entry per engine:
    - the reason **class**, one of `captcha`, `too_many_requests`, `access_denied` or `other`.
      Upstream's free-text `suspend_reason` or reason text is mapped to a class and is never
      stored or shown raw. A raw reason, cut to 200 characters, goes only to the daemon's log;
    - `until`, as wall-clock UTC;
    - the source.

    **Every `until` is clamped to at most now plus 15 days** (upstream's longest suspension) when
    it is written, whatever the source. A garbled or hostile report therefore cannot take an
    engine out for longer. Agent-visible text and Settings show only the class and the time
    left.
  - **Source 1: the launcher's report (preferred).** The launcher exposes a token-gated
    `GET /imperium/suspensions`. It reads each engine processor's
    `suspended_status.suspend_end_time` and `suspend_reason` in-process and returns the
    remaining seconds. The daemon reads it after each search whose `unresponsive_engines` is
    not empty, and before every planned stop. These are exact upstream durations. The route
    relies on upstream internals, so the D2 smoke test checks that it answers for the pin.
  - **Source 2: the reason text (fallback).** If the route fails, the daemon maps the reason
    text from `unresponsive_engines` to upstream's class, with the locale fixed to `en`:
    "CAPTCHA" becomes `SearxEngineCaptcha`, "too many requests" becomes
    `SearxEngineTooManyRequests`, and "access denied" becomes `SearxEngineAccessDenied`. It
    then uses the longest upstream duration for that class: 15 days for a CAPTCHA (Cloudflare's
    duration, since the text does not say which CAPTCHA), 1 h for a 429, and 24 h for an access
    denial. Any other error gets upstream's `ban_time_on_fail` and is not persisted.
    Source 2 sets `until` only when the engine has no active entry. It never extends an active
    one, so repeated `Suspended: …` reports for the same engine (upstream repeats them on every
    search during a suspension) do not push `until` later. Source 1 may replace an entry, within
    the clamp, because it reads upstream's own end time.
  - **Effect on the settings file.** The generator leaves an engine whose `until` is in the
    future out of `keep_only`. It restores the engine at the first start after `until`, and at
    a running instance's next restart between queries. When every enabled engine is suspended,
    `web_search` answers `Blocked` with each engine's reason and time left, without starting
    the instance.
  - **What the user sees.** Settings, Web shows each suspended engine with *Resume now*, a user
    setting change that clears the entry. An agent cannot clear it.
- **Language.** `web.local.language` (default `auto`, SearXNG's `default_lang: ""`) is passed as
  the `language` query parameter.
- **How SearXNG presents itself to engines (disclosed, not changed).** SearXNG's HTTP client is
  `curl_cffi` with `impersonate = "chrome"` by default (`searx/network/client.py`), and it sends a
  random Firefox `User-Agent` from `searx/data/useragents.json`. So engines see a browser, not
  Imperium. Imperium's own requests keep the honest `User-Agent`. The disclosure (D8) says that
  SearXNG presents itself as a web browser to the engines. Turning impersonation off
  (`impersonate: none`) would likely get the default engines blocked at once. Decided
  (2026-11-29): accepted, with the disclosure in the app (D8). Challenge-solving engines stay
  refused.

### D6. The provider chain, fallbacks and migration

**The search provider stays swappable; `local` is the default, never the only option** (user
requirement, [decided](#decided-2026-11-29), 8):

- The provider is a user setting, `web.search` plus `web.search_fallback`, as it is today.
  `local` (SearXNG on this computer) is the default value. Every existing provider stays
  selectable: `searxng` (a SearXNG URL), `brave`, `tavily`, `kagi`, `exa`, and any provider
  registered later. `none` turns search off. The user can turn local search off entirely by
  choosing another provider or `none`, and can remove the installation.
- The engines inside local SearXNG are user settings too (`web.local.engines`). Each one can be
  switched on or off, Google, Bing and Brave included.
- No code path hard-wires SearXNG. `local` is one `SearchProviders` registration among the
  others. The chain is built from `web.search` and `web.search_fallback` only. The supervisor
  runs the instance only while `local` is in the chain, and starts nothing otherwise. Switching
  providers takes effect at the next search, with no reinstall, and switching back to `local`
  reuses the installed instance.
- Removing the installation (`local_search.remove`) leaves `web.search` as the user set it.
  When that names `local`, the chain simply has no `local` entry: the user's fallbacks answer,
  or, with none, `web_search` says that local search is not installed and that another
  provider can be chosen in Settings, Web. The settings are never rewritten behind the user.
- The app's Settings, Web page has a provider picker (primary and ordered fallbacks) and the
  local engine list (stage 5). In a terminal, `imperium config set web.search <provider>` and
  `imperium config set web.search_fallback …` stay the way to switch. Both are user-only: the
  floor asks for an agent's command, and the daemon refuses an agent peer's `config.set` (D7).

- **A new provider name, `local`.** It is separate from `searxng`, which stays "a SearXNG
  instance at `web.searxng_url`" (the user's own or a remote one). `local` has no URL. Its
  builder in `SearchProviders` takes an `Arc<dyn LocalSearch>` from the daemon. That trait
  ensures the instance is running and returns `(base_url, token)`, so `imperium-web` stays
  independent of the supervisor. The provider sends `GET /search?q=…&format=json&language=…`
  with the token header, parses `results` with the existing `parse_hits`, and reads
  `unresponsive_engines` (D9). The local hop gets one retry on a 5xx or a refused connection
  (after a restart), no `Retry-After` waits, and no redirects, as for every provider.
- **Default.** `WebSettings::default().search` changes from `none` to `local`. Until local
  search is installed, `local`'s builder returns no provider, so the chain is empty for a default
  config. `web_search` then answers that local search is not installed, and that the agent must
  ask the user to install it from Settings, Web (or with `imperium search local install` in
  their own terminal). The agent gets no command to run it with. `web.search_fallback` stays
  empty by default, so nothing hosted is ever tried unless the user adds it.
- **The offer.** `local_search.status` carries an `offer` (what it would download, from where,
  and how much) while `web.search` or `web.search_fallback` names `local` and nothing is
  installed. The desktop shows it in Settings, Web, in onboarding's web step, and as a card the
  first time a session's `web_search` meets "not installed". `imperium search local status`
  prints it with the command that approves it. The offer never installs anything.
- **Migration** (from the user's `config.toml` as it is; nothing is rewritten):

| Existing setting | After this plan |
| --- | --- |
| No `web.search` key (the old default `none`) | Default `local`. Search is "not installed" (as before: no search) plus the offer. No traffic until the user installs it. |
| `web.search = "none"` written explicitly | Unchanged: search stays off, and no offer is shown. |
| `searxng` with a loopback `web.searxng_url` (a self-run instance) | Unchanged. |
| `searxng` with a remote URL, or `brave`, `tavily`, `kagi`, `exa` | Unchanged: it is the user's own choice. Settings, Web shows a one-time notice that this provider is a hosted service, with *Install local search and use it* (which runs the consented install, then sets `web.search = "local"` and moves the old one into `web.search_fallback` only if the user ticks that) and *Keep*. |
| A key provider in `web.search_fallback` | Unchanged, and listed in the same notice. |

`local` may also appear in `web.search_fallback`, for a user who keeps a hosted primary.

### D7. Security

Threat model. The assets are the user's network identity (their IP to engines), the daemon's
authority to install and run code, and the machine's LAN. The attackers are an agent steered
by injected content (running commands under the policy tier), a web page in the user's browser
(CSRF or DNS rebinding to a loopback port), another process or user on the same machine, and a
compromised download.

- **Install, update, use and remove are the user's own calls.** `local_search.install
  {commit}`, `local_search.update {commit}`, `local_search.use {commit}` and
  `local_search.remove` are answered only to a process of the user's own on the local socket
  (`peer::may_grant`, as `runtime.install` is). They are refused for an agent's shell, a mod, a
  phone, TCP or server mode. The `commit` in the call must equal the running pin (or, for `use`,
  an installed commit), so the approval is for exactly what was shown. The desktop calls them
  through `runtime_user_call`, and the CLI from the user's terminal.
- **Floor.** An agent's `imperium search local install|update|use|remove` asks the person every
  time in every mode (a new rule beside the runtime one in `floor.rs`). File tools are already
  refused under `<data>/runtimes` (which covers the install, `run/settings.yml` and uv), and the
  OS and container tiers mount it read-only. The same limits as for runtimes apply: under the
  `policy` tier the command-text floor is a speed bump, and the user-only RPC check is a guard by
  process ancestry, not a boundary ([04](../04-models-and-routing.md#runtimes)).
- **`web.*` becomes user-only on `config.set`.** Today an agent's `imperium config set web.…` is
  floored on the command line (`changes_web_setting`), but the daemon's `config.set` of a
  `web.*` key does not check the caller: `user_only_setting` covers only `runtime.*` binary keys
  and `mcp.trusted_projects` (`crates/imperium-policy/src/permissions.rs`, line 455), and
  `rpc/access.rs` covers `phone.*` and `api.*`. This plan builds on
  [#366](https://github.com/Densetsu152637/Imperium-AI/pull/366). That PR moves the daemon's
  user-only keys into two lists in `crates/imperium-core/src/rpc/access.rs`: `ACCESS_SETTINGS`
  (`phone`, `api`) and `WIDENING_SETTINGS`, which already holds `web.allow_domains`. It mirrors
  both lists in the desktop's `apps/desktop/src/settings/userOnlySettings.ts` and
  `apps/desktop/src-tauri/src/runtime_call.rs`. This plan replaces `web.allow_domains` in
  `WIDENING_SETTINGS` with the whole `web` group, so the bare `web` table and every `web.*` key
  (`web.search`, `web.search_fallback`, `web.searxng_url`, `web.local.*`, the key settings,
  `web.archive_fallback`, `web.allow_domains` and the rest) need the user's own call. The change
  goes into all three lists in one stage. These keys decide where queries and fetches go, so a
  token holder that is not the user changing one would widen its own reach.
- **Loopback only.** `bind_address: 127.0.0.1` in the file, `127.0.0.1` on the server's
  command line (Granian's `--host`, or waitress's `host`), and a start-time check that the listening socket is on `127.0.0.1` (from the OS
  socket table). A wildcard listener fails the start. There is no setting to change the
  address, and nothing for remote access. Phones and remote clients search through the daemon's
  `web_search`, never the instance.
- **The launcher's gate** (`runtimes/searxng/imperium_searxng.py`, Imperium's own code, copied
  to `<data>/runtimes/searxng/<commit12>/` at install and run by that absolute path, D4). It
  starts the chosen server (D1) and is a WSGI wrapper around `searx.webapp:app` that, before SearXNG
  sees a request:
  - allows only `GET /healthz`, `GET /search`, `GET /config` and its own
    `GET /imperium/suspensions` (D5), and answers 404 to everything else, including `/image`,
    `/preferences`, `/stats`, `/metrics` and the HTML pages;
  - requires `IMPERIUM_SEARCH_TOKEN` (32 random bytes per launch) in an `X-Imperium-Search-Token`
    header, compared in constant time, on everything but `/healthz`;
  - requires `Host` to be exactly `127.0.0.1:<port>`, and refuses any request with an `Origin`
    or `Sec-Fetch-Site` header;
  - answers a missing or wrong token with 401, and a wrong `Host` or a browser header with 403.

  A browser cannot set the custom header cross-origin without a preflight that SearXNG does not
  answer. A rebinding page fails the `Host` check, and another local process lacks the token. A
  process squatting the port never receives the token, because of D4's owner check. The token
  and the secret are passed in the child's environment, never written to disk. On every OS a
  same-user process can read a child's environment: on Linux through `/proc/<pid>/environ`, on
  macOS through `sysctl(KERN_PROCARGS2)`, and on Windows by reading the process's PEB with
  `PROCESS_VM_READ`, which a same-user process is granted by default. That is the same exposure
  as the daemon's endpoint file. It is a documented residual, not a boundary.
- **`secret_key`.** SearXNG uses it "for cryptography purpose"
  ([server settings](https://docs.searxng.org/admin/settings/settings_server.html)), notably the
  HMAC that guards its `/image` proxy (`webapp.py`, `image_proxy`). That route fetches any URL
  whose HMAC is valid, so a guessable key would make it an SSRF into the LAN. Imperium generates
  32 random bytes per launch as `SEARXNG_SECRET`, never stores it, and keeps `/image` closed at
  the gate regardless. The cookies it signs are not used, since the daemon sends none.
- **SSRF.** Through the gate, the instance makes requests only to the URLs of the engines in
  `keep_only`. Those are fixed by the pinned engine modules and their `base_url`s in upstream's
  settings, which the generated file never overrides. A query is a search term, never a URL that
  SearXNG fetches. Result URLs are returned as data. Opening one is `web_fetch`, with its own
  approval, domain, private-address and `robots.txt` rules. The generated file sets no
  `outgoing.proxies` and no `source_ips`. Proxy environment variables are the user's own.
- **Exfiltration through queries.** The existing threat model
  ([05](../05-tools-and-isolation.md#built-in-tools)) stays: a steered agent can put data in a
  query. Now it goes to the enabled engines rather than one provider. The mitigations (search
  off, a local-files profile, an ask rule on `web_search`) are unchanged.
- **Supply chain.** The source digest and hashed lock are pinned in this repository and
  reviewed in the pin PR. Downloads go only to GitHub and PyPI hosts: `api.github.com`, the
  `github.com`, `codeload.github.com`, `objects.githubusercontent.com` and
  `release-assets.githubusercontent.com` hosts its archive and asset requests redirect to,
  `pypi.org` and `files.pythonhosted.org`, plus uv's Python source (python-build-standalone's
  GitHub release assets, on the same GitHub hosts). Every byte is still checked against a
  digest pinned here or in uv's own metadata. `cargo-deny` is not involved, since this is Python. The pin script fails if a
  dependency has a known advisory (`pip-audit` against the lock).
- **Licence.** SearXNG is AGPL-3.0. Imperium does not ship or modify it: the user's install
  fetches upstream source unchanged, and Imperium's launcher is a separate module that imports
  it. The instance serves only the user's own daemon on loopback, not users over a network. The
  install prompt names the licence and links its source at the pinned commit.

### D8. Privacy disclosure in the app

Shown before the install (the prompt, which also lists downloads and sizes), in Settings, Web
under the local search card, and in `imperium search local status`:

> **Local search runs SearXNG on this computer.** Your searches do not go to an Imperium server
> or a search API. SearXNG sends each search directly from this computer, from your internet
> address, to the search engines you turned on (now: DuckDuckGo, Wikipedia, Google, Bing, Brave
> and the other defaults). Those engines see
> your address and the search, as when you search in a browser, but no cookies or account.
> SearXNG presents itself to them as a web browser. An engine can block or limit searches from
> your address. Imperium reports it and does not try to get around it.

- The card lists the enabled engines, each one's state from recent searches (answering,
  suspended with the reason and until when, or erroring), and the pinned commit and licence.
- `web_search` results that came from `local` end with `Answered by search provider: local
  (SearXNG on this computer: <engines that answered>)`.
- Beside each engine that upstream disables by default (Google, Bing and Brave among them,
  which Imperium turns on), a one-line note: "Upstream SearXNG leaves <engine> off by default.
  It may block searches from your address, and Imperium then pauses it for the time upstream
  sets."

### D9. Failure modes and how they are reported

| Failure | Detected by | Reported as | Chain behaviour |
| --- | --- | --- | --- |
| Not installed | no `managed.json` | "Local search is not installed; ask the user to install it in Settings, Web" | Provider absent; the next provider in the chain, if any |
| Start fails or times out | exit before `/healthz`, or 60 s | "Local search could not start: <log tail>" | Failed provider; next provider |
| Crash loop | 3 exits in 10 min | Same, plus status `failed` | Failed until the user restarts it |
| Some engines blocked | `unresponsive_engines` = `[name, reason]` (`webutils.get_translated_errors`; "Suspended: …" when upstream suspended it) | Results, then `Engines that did not answer: google (Suspended: CAPTCHA), bing (too many requests)` | Answer stands |
| Every engine blocked, or no results while some engine reports a CAPTCHA, access denial or 429 | the same, with zero results | `WebError::Blocked` with each engine's reason | Blocked, so the next provider is tried, like any provider ([05](../05-tools-and-isolation.md#blocked-pages-and-search-fallbacks-implemented)) |
| No results and no engine errors | empty `results` | "found nothing" | Next provider, as today |
| `json` refused (403) | status 403 from `/search` | "Local search is misconfigured (JSON format off)"; it should not happen, and the `/config` check catches it at start | Failed provider |
| Pacing limit | Imperium's token bucket | "Local search is pacing searches (20 a minute); try again shortly" | Not a failure; no fallback |
| Gate refusal (bad token) | 401 or 404 from the gate | Internal error, logged; instance restarted with new secrets | Failed provider |
| Port squatted | D4's owner check finds another process on the listener | "Another program is listening on the port local search chose"; no token sent | Failed provider; the next start picks a new port |
| Every enabled engine suspended (persisted, D5) | `suspensions.json` | `WebError::Blocked` with each engine's reason and time left; the instance is not started | Blocked, so the next provider is tried |

Engine state for the Settings card comes from the persisted suspension record (D5) and the
`unresponsive_engines` of recent searches. No extra requests are made to the engines, and the
instance is asked only through the launcher's `/imperium/suspensions` after a search. Imperium
never retries a suspended engine sooner, never solves a challenge, and never switches the
user's IP or uses a proxy.

### D10. Tests without network flakiness

- **Rust tests (CI, every PR touching the crates).** A fake SearXNG: a tiny HTTP server in the
  test that answers `/healthz`, `/config` and `/search` with canned JSON (results,
  `unresponsive_engines`, 403, 5xx, slow). They cover parsing, the block mapping, pacing, the
  token header, the chain and migration. A fake `Runner` and fake downloads cover the install
  steps, digest mismatch, lock refusal, an interrupted install leaving no record, the two-kept
  rule, rollback, the uv double digest and the install environment allowlist. A fake `granian`
  (a test binary) covers:
  - port retry, the health timeout, crash restart and the crash-loop limit;
  - the owner check against a fake impostor on the port;
  - the leftover sweep by pid, start time, launch id and venv path;
  - suspensions persisted across an idle stop and a restart;
  - idle stop, and the environment allowlist.

  The policy tests cover the user-only RPCs, the `web` table in the widening lists (bare `web`
  and `web.local.engines`), the floor rule and the refused engines. No Python, no SearXNG, no
  network.
- **searxng-live (a new workflow).** It runs on Linux, macOS and Windows when `runtimes/searxng*`,
  the launcher or the local-search code changes, and by hand. It is not in the CI gate until it
  has been stable for two weeks ([decided](#decided-2026-11-29), 7). It does the real install
  through the daemon's code path, with the pip cache keyed on the lock's hash (the only network
  is GitHub and PyPI for the install). It then runs SearXNG with one engine. That engine is
  upstream's generic `json_engine` with `enable_http: true` and a `search_url` pointing at a
  fake engine on loopback in the job, with `keep_only` limited to it. The checks:
  - a search returns the fake's results;
  - a fake answering 429, then 403, gives `unresponsive_engines` and the `Blocked` mapping;
  - the gate probes of goal 3, plus that a LAN address of the runner does not connect;
  - `/imperium/suspensions` after the 429, and that the suspension holds across a restart;
  - on Windows, the native launcher under Granian and under waitress;
  - the D2 smoke test;
  - the D4 leftover sweep after a killed daemon, on all three OSes, under both servers;
  - the egress check of stage 2: nothing but loopback after the install.

  No query reaches a real engine.
- Real-engine behaviour (whether DuckDuckGo answers today) is never a CI check. It is upstream's
  concern and varies by IP, so it is left to the pin bump's manual note.

## Current state (found on `experimental` at `16265aff`)

- `web_search` providers: `searxng` (URL), `brave`, `tavily`, `kagi`, `exa`
  (`crates/imperium-web/src/search.rs`). The `Searxng` provider sends `q` and `format=json` and
  reads `results` only, ignoring `unresponsive_engines`.
- The chain is built in `crates/imperium-core/src/state/create.rs` (around line 195). The
  default is `web.search = "none"` (`crates/imperium-config/src/settings.rs`, `WebSettings`).
- `web.*` changes are floored on the command line (`floor.rs`, `changes_web_setting`) but are
  not user-only on the daemon's `config.set` (D7). Open PR #366 moves the daemon's user-only keys into `ACCESS_SETTINGS` and `WIDENING_SETTINGS` (with `web.allow_domains`); stage 4 builds on it.
- Runtime install patterns to reuse: GitHub API asset download with digest and guarded unpacking
  (`imperium-local` `runtime_release.rs`, `runtime_update.rs`), the `uv` environment and fake
  `Runner` (`vllm_env.rs`), WSL helpers (`wsl.rs`), the child-process supervisor (`process.rs`),
  the user-only gate (`imperium-core` `peer.rs`, `runtimes.rs`), and the desktop's
  `runtime_user_call`.
- [13](../13-decisions.md) lists "Default web search provider (SearXNG vs a paid API)" as an
  open question for the user. The user's decision above settles it (stage 6 records it).

## Scope and non-goals

- In scope: install, update, rollback and remove of a managed SearXNG; its lifecycle; the
  `local` provider; settings, migration and the user-only change; app and CLI surfaces;
  disclosure; tests and searxng-live; docs 05, 10, 13 and the roadmap.
- Non-goals: a container mode (revisit, [risks](#risks)); an HTML search page for the user (the
  gate closes it); Imperium-side query screening; engine-specific scraping inside Imperium;
  proxies, Tor or IP rotation; any hosted search, including a public SearXNG instance as a
  default fallback; changing upstream SearXNG.

## Assumptions

- Granian runs SearXNG on Windows natively with the `pwd` stub (stage 1 confirms; else
  waitress, else WSL2 mode in stage 2b).
- GitHub's tarball for a fixed commit is byte-stable. If GitHub changes archive generation, the
  digest fails closed and a pin bump fixes it.
- Upstream keeps `/healthz`, the JSON format, `unresponsive_engines`, `use_default_settings`
  with `keep_only`, and the `SEARXNG_SETTINGS_PATH`/`SEARXNG_SECRET` variables. The pin script's
  smoke test catches a break.
- Resource caps (item 68) land first or alongside. Without them the instance runs uncapped like
  today's model servers.

## Relevant paths

- `crates/imperium-web/src/search.rs`, `lib.rs` (provider, messages)
- `crates/imperium-core/src/state/create.rs`, new `local_search.rs`, `rpc/` (methods,
  `access.rs` after #366), `peer.rs`
- `crates/imperium-limits/` (the `search` class), and [resource caps](resource-caps.md) L1 and L6
  (this revision adds the `search` class row)
- `crates/imperium-local/src/` (new `searxng_env.rs`, reusing `runtime_release.rs`,
  `vllm_env.rs`, `wsl.rs`, `process.rs`)
- `crates/imperium-config/src/settings.rs`, `registry.rs`
- `crates/imperium-policy/src/permissions.rs`, `floor.rs`
- `crates/imperium-protocol/` (new methods; next free minor at merge)
- `crates/imperium-cli/` (`imperium search local …`)
- `apps/desktop/src/settings/` (Web section, `userOnlySettings.ts`),
  `apps/desktop/src-tauri/src/runtime_call.rs`
- `runtimes/searxng.env`, `runtimes/searxng/` (`requirements.lock`, `engines.txt`,
  `engines-refused.txt`, `imperium_searxng.py`), `scripts/searxng-pin.sh`
- `.github/workflows/searxng-live.yml`
- Docs: [05](../05-tools-and-isolation.md), [10](../10-configuration.md),
  [04](../04-models-and-routing.md) (cross-link only), [13](../13-decisions.md),
  [12](../12-roadmap.md)

## Related docs

[05, web tools](../05-tools-and-isolation.md#built-in-tools) owns the provider chain and block
rules. [04, runtimes](../04-models-and-routing.md#runtimes) owns the install and update pattern
this plan copies. [Resource caps](resource-caps.md) owns cap units. Where this plan and the
numbered docs disagree after a stage lands, the numbered doc wins and this plan is corrected.

## Stages

Smallest first. Each stage is one PR to `experimental`, CI green ("CI gate") before merge.

### Stage 1: Windows spike and the launcher

- Objective: settle D1's server order with evidence before building on it. Write
  `runtimes/searxng/imperium_searxng.py`, which holds:
  - the gate, including `/imperium/suspensions`;
  - the `pwd` stub;
  - the `--imperium-launch` marker;
  - the waitress entry point.

  Also write a throwaway `scripts/searxng-spike.sh`. It installs a candidate pin with uv and the
  hashed `--only-binary` lock, runs the launcher under Granian and then waitress against the
  fake `json_engine`, and probes it.
- Depends on: none.
- Owned paths: `runtimes/searxng/imperium_searxng.py`, `runtimes/searxng/requirements.lock`,
  `runtimes/searxng.env`, `scripts/searxng-spike.sh`, `.github/workflows/searxng-live.yml`
  (spike form, `workflow_dispatch` only). The pin script is stage 2's.
- Acceptance checks: searxng-live (dispatch) runs on `windows-latest`, `macos-latest` and
  `ubuntu-latest`, and under each server. Each run must show:
  - `/healthz` 200, and a fake-engine search returning results;
  - `/image` 404, a wrong token 401, and a wrong `Host` 403;
  - the listener on `127.0.0.1` only;
  - `/imperium/suspensions` reporting the fake engine after it answers 429.

  The job log also records, per OS and server: the measured install size and time (replacing
  D2's estimates), the start time to `/healthz`, and whether the server passed. D1's order then
  holds as written, or the log names the failing import, and Windows needs
  [stage 2b](#stage-2b-wsl2-mode-only-if-stage-1-or-a-pin-needs-it).
- Status: pending.
- Handoff notes: no Rust in this stage. Confirm the signature of Granian's Python API
  (`granian.Granian`, and its `address`, `port`, `interface`, `workers`, `blocking_threads` and
  `working_dir` parameters and `serve()`) at the pinned Granian version. Confirm that, under
  `python -I`, Granian's spawned workers import `imperium_searxng:app` on all three OSes
  (Windows spawns rather than forks). The import works either through `working_dir` or through
  the launcher's own `sys.path[0]` insert repeated in the worker; record which one works.
  `-I` puts neither the working folder nor the script's folder on `sys.path`, so the launcher's
  insert is what makes its own imports work under both `--serve` values. Check whether
  `searx.search.initialize(check_network=True)` makes network requests at start with only
  `json_engine` on. If it does, list them in D7. Stage 2's egress check then enforces the
  result.

### Stage 2: managed install, pins and the native launcher

- Objective: D2 and D3 in `imperium-local`:
  - plan the install, and discover or download uv, checked against both `UV_SHA256_<target>`
    and GitHub's digest;
  - verify the source digest, then the hashed `--only-binary` sync, under the install
    environment allowlist;
  - run the smoke test, which picks the server;
  - write `managed.json` and `active.json`;
  - update side by side, `use` rollback, and remove.

  It also adds the pin script: ancestry, merge-time age, `seen.txt`, the generated review
  section, and the `engines.txt` / `engines-refused.txt` generation. Native mode only. WSL2 is
  stage 2b.
- Depends on: stage 1.
- Owned paths: `crates/imperium-local/src/searxng_env.rs` (new), shared helpers extracted from
  `runtime_release.rs`/`vllm_env.rs` without behaviour change, `runtimes/searxng*`,
  `scripts/searxng-pin.sh`, `.github/workflows/searxng-live.yml` (path-triggered).
- Acceptance checks (CI, fake runner and downloads):
  - the exact commands, in order;
  - the install environment matches the golden allowlist, and a planted
    `UV_PYTHON_INSTALL_MIRROR`, `UV_PYTHON_DOWNLOADS_JSON_URL`, `UV_INDEX_URL` or `PIP_INDEX_URL`
    is absent from the child;
  - installs nothing: a source digest mismatch, a lock hash mismatch, a uv asset matching
    GitHub's digest but not `UV_SHA256_<target>` (and the reverse), or an archive with `..`;
  - an interrupted install leaves no `managed.json`;
  - the update keeps two installs, and `use --commit` switches without a download;
  - uv from PATH below `UV_MIN_VERSION` is not used.

  Pin-script tests run on recorded API answers. They refuse a commit that is not an ancestor of
  `master`, and a commit whose author date is old but which was merged two days ago. Their
  generated review section contains the diff stat and the four path groups.

  searxng-live, on three OSes:
  - a real install, and the D4 leftover sweep after a killed daemon, under Granian and under
    waitress (and an unrelated process given the same command line survives);
  - an **egress check**. With only `json_engine` on, from install to the last search, every
    connection the child tree opens goes to loopback. The exception is the install only, which
    may reach D7's download hosts: `api.github.com`, `github.com`, `codeload.github.com`,
    `objects.githubusercontent.com`, `release-assets.githubusercontent.com`, `pypi.org` and
    `files.pythonhosted.org`. Any other peer fails the job, so plugins and startup checks are
    covered.
    - On Linux this is `strace -f -e trace=connect`, which sees every `connect` and is the
      complete check.
    - On macOS and Windows the child tree's sockets are polled every 100 ms (the D4
      socket-table code). That is best effort: a connection shorter than the interval can be
      missed. Those two OSes rely on the Linux run, which uses the same pin and settings, for
      completeness.
- Status: pending.
- Handoff notes: keep the extraction rules shared with llama.cpp, not copied.

### Stage 2b: WSL2 mode (only if stage 1 or a pin needs it)

- Objective: D1's third fallback, built only when a pin's native smoke test fails under both
  servers on Windows. It defines what differs from native mode:
  - **Prerequisite.** WSL with a distro must already exist. Imperium never runs
    `wsl --install`. The offer shows that command, what it changes (an administrator change, a
    reboot, a distro download) and why. It is a separate install with its own consent, which
    the user runs.
  - **Install.** The same D2 steps inside the distro, under
    `~/.local/share/imperium/runtimes/searxng/<commit12>/`, through `wsl.exe -d <distro> --exec`
    (no shell), with the same environment allowlist.
  - **Lifecycle.** The daemon starts `wsl.exe -d <distro> --exec <venv>/bin/python -I
    <install>/imperium_searxng.py --serve granian|waitress …`, bound to `127.0.0.1` in the distro, and reaches it through WSL localhost
    forwarding. Stop kills the Linux process group inside the distro by its recorded pid and
    start time (`wsl.exe --exec kill`), then the `wsl.exe` process. An idle stop does not shut
    down the distro.
  - **Cap.** The `search` class applies to the `wsl.exe` tree on the Windows side. The Linux
    side gets `prlimit --as` and a `ulimit -u` equivalent from the same numbers, as resource
    caps L5 does for WSL.
  - **Owner check.** On the Windows side, the forwarded listener belongs to `wslrelay` or
    `wslhost`. So the check runs inside the distro instead: D4's Linux inode-to-pid walk, over
    the child's Linux tree, through `wsl.exe --exec`. In mirrored networking mode, the Windows
    table shows the distro's VM process, and the in-distro check still decides.
  - **Sweep.** `instance.json` also records the distro, the Linux pid with its start time, and
    the launch id. The sweep runs inside the distro with D4's three conditions.
- Depends on: stage 2.
- Owned paths: `crates/imperium-local/src/searxng_env.rs` (WSL mode), `wsl.rs` (shared
  helpers), `crates/imperium-core/src/local_search.rs` (WSL lifecycle).
- Acceptance checks (CI, fake `wsl.exe` script, as vLLM's WSL tests do): the exact `wsl.exe`
  command lines; refusal when WSL is absent, with the offer text and no install attempted; the
  in-distro owner check and sweep on fake `/proc` data; the Linux-side limits on the command
  line.
- Status: pending (conditional).

### Stage 3: supervisor and the `local` provider

- Objective: D4, the launch and lifecycle in `imperium-core`, the owner check, the suspension
  record (D5), and the `local` provider with D9's reporting and pacing in `imperium-web`. The
  provider is not yet the default.
- Depends on: stage 2.
- Owned paths: `crates/imperium-core/src/local_search.rs` (new), `state/create.rs`,
  `crates/imperium-limits/` (the `search` class, per the resource-caps L6 row),
  `crates/imperium-web/src/search.rs`, `lib.rs`, `resilience_tests.rs`.
- Acceptance checks (CI, fake SearXNG and fake `granian`):
  - on-demand start, once, under concurrent queries; port retry; a health timeout with the log
    tail;
  - crash restart, and the 3-in-10-minutes limit;
  - **the impostor test.** A fake impostor that binds the chosen port first and answers
    `/healthz` never receives a request carrying the token, and the start fails with the
    squatting message;
  - **the leftover sweep**, in Granian mode and in waitress mode. It stops the recorded process
    only when the pid, the start time, the launch id and the launcher script's absolute path all
    match. A process with a reused pid and a different start time survives, and so does one
    with the same name but no marker;
  - the launch command line is golden for both `--serve` values: the venv python, `-I`, the
    launcher's absolute path under `<commit12>/`, and the marker;
  - **the updated launcher.** An installed `<commit12>/imperium_searxng.py` that differs from
    the running binary's embedded launcher (an older version, and separately a tampered one) is
    rewritten from the embedded copy, `managed.json`'s hash is updated, and the fake server then
    starts from the rewritten file. No download is attempted and no consent is asked;
  - **the suspension test.** An engine is suspended, once by the fake's `/imperium/suspensions`
    and once by the reason text alone. After an idle stop and a restart, the engine is still
    left out of `keep_only` until `until`, and is restored after it. When every engine is
    suspended, the result is `Blocked` without a start;
  - **the suspension limits.** Repeated `Suspended: CAPTCHA` reports for an engine that already
    has an active entry do not move its `until`. A source 1 report of 400 days is stored as now
    plus 15 days. A 5 KB or control-character `suspend_reason` is stored and shown only as its
    class.
  - idle stop; the environment allowlist golden list;
  - `unresponsive_engines` reported; all-blocked gives `Blocked` and falls through the chain;
    403 maps to misconfigured; pacing;
  - **switching providers.** With a fake SearXNG running as `local`, setting `web.search` to a
    fake `brave`, searching, and setting it back to `local` and searching again works. The
    instance is stopped while unused and started again with no reinstall. After
    `local_search.remove`, a chain of `local` then a fake `brave` is answered by `brave`, and a
    chain of `local` alone gives the not-installed message.
- Status: pending.

### Stage 4: settings, user-only `web`, RPCs, floor and CLI

- Objective: the `[web.local]` keys and the settings-file generator (D5), and
  `web.search = "local"` as the new default with the migration table (D6). It makes the whole
  `web` table user-only. This builds on
  [#366](https://github.com/Densetsu152637/Imperium-AI/pull/366): `web` replaces
  `web.allow_domains` in `WIDENING_SETTINGS`, in all three lists together:
  - `crates/imperium-core/src/rpc/access.rs`;
  - `apps/desktop/src/settings/userOnlySettings.ts`;
  - `apps/desktop/src-tauri/src/runtime_call.rs`.

  It also adds `local_search.status|install|update|use|remove`, the floor rule,
  `imperium search local …` and the refused engines.
- Depends on: stage 3, and #366 merged. If #366 is still open, this stage waits for it rather
  than adding a fourth list.
- Owned paths: `crates/imperium-config/src/settings.rs`, `registry.rs`,
  `crates/imperium-policy/src/permissions.rs`, `floor.rs`, `crates/imperium-core/src/rpc/`
  (including `access.rs`), `crates/imperium-protocol/` (next free minor at merge),
  `crates/imperium-cli/`, `apps/desktop/src/settings/userOnlySettings.ts` and its test,
  `apps/desktop/src-tauri/src/runtime_call.rs`.
- Acceptance checks (CI):
  - generated settings match a golden file for default and custom settings, and for a
    suspended engine. The default `keep_only` is `engines.txt` plus `google`, `bing` and
    `brave`, each with `disabled: false`, and turning any one off drops it;
  - **switching providers through the settings.** The user's `config.set` of `web.search` to
    `none`, to each of `searxng`, `brave`, `tavily`, `kagi` and `exa`, and back to `local`
    gives the expected chain each time, with no install or remove call. An agent peer's
    `config.set web.search` is refused, and the floor asks for an agent's
    `imperium config set web.search brave`;
  - `keep_only` never contains a refused engine, and `config.set` refuses one;
  - an agent peer's `config.set` of the bare `web` table, of `web.search` and of
    `web.local.engines` is refused with the widening message, and a user's call passes. The
    same three keys are user-only in `userOnlySettings.test.ts`, and `runtime_call.rs` accepts
    them;
  - each `local_search.*` mutation from an agent peer is refused, and a `commit` not equal to
    the pin is refused;
  - floor tests for `imperium search local install`: plain, wrapped and quoted;
  - a default config gives `local` with an empty chain and the not-installed message, and an
    explicit `none` and each existing provider are untouched.
- Status: pending.

### Stage 5: the app

- Objective: Settings, Web: the local search card, the one-time hosted-provider notice, the
  first-use card, and onboarding's web step. The Web page has a **provider picker**: the
  primary (`local`, `searxng` with a URL, `brave`, `tavily`, `kagi`, `exa` or none), the ordered
  fallbacks, and key and URL fields for the hosted ones. Below it is the local search card,
  which covers:
  - install and update, with the D8 disclosure and the download list;
  - the engine list, with a switch for each engine (Google, Bing and Brave included), its
    state, and *Resume now* for a suspended engine;
  - safe search, the start mode, restart and remove;
  - for Windows in WSL2 mode, the separate WSL consent offer.

  Calls go through `runtime_user_call`. Stage 4 already added `web` to the user-only lists.
- Depends on: stage 4.
- Owned paths: `apps/desktop/src/settings/` (the Web section), `apps/desktop/src/onboarding/`
  (or its current home).
- Acceptance checks (CI, `scripts/check-web.sh`): component tests for each card state (not
  installed, installing with progress, running, engine suspended, failed with the log tail,
  update available), that the install button sends exactly the shown commit, and that `web.*`
  edits route through the user call. The UI is verified with the project's browser tests, not
  by hand.
- Status: pending.

### Stage 6: docs and close-out

- Objective: docs 05 (the local provider, disclosure, failure table, threat-model update), 10
  (`web.search` default and `[web.local]` keys), 13 (record the decision; close the open
  question), the roadmap item done; searxng-live joins the CI gate if it has been stable.
- Depends on: stage 5.
- Owned paths: `docs/05-tools-and-isolation.md`, `docs/10-configuration.md`,
  `docs/13-decisions.md`, `docs/12-roadmap.md`, this plan, `.github/workflows/ci.yml` (only to
  add the gate need).
- Acceptance checks: docs CI (markdownlint, links) green; every key in `registry.rs` under
  `web.local` documented in 10.
- Status: pending.

## Risks

- **Upstream breaks Windows further.** The pin script's three-OS smoke test refuses that pin,
  and Windows moves to WSL2 mode, or the pin waits.
- **Default engines get blocked from home IPs.** This is inherent to the user's decision. D9
  makes it visible, and the user can add engines or a fallback provider of their own.
- **Container mode demand.** Revisit when a user without uv-friendly Python (for example a
  locked-down Windows) asks for it, or Windows native and WSL both fail for a pin. It would use a
  pinned image digest from `ghcr.io/searxng/searxng` with the same gate and loopback publish
  (`-p 127.0.0.1:<port>:8080`).
- **Release cadence vs engine breakage** (D3's revisit condition).
- **Same-user processes can read the token and the secret** from the child's environment on
  every OS: Linux `/proc/<pid>/environ`, macOS `KERN_PROCARGS2`, and Windows the process's PEB
  (D7). This is documented. The OS and container tiers are the boundary, as elsewhere.
- **The egress check is complete only on Linux.** `strace` sees every `connect` there. The
  100 ms socket polling on macOS and Windows can miss short connections, so those runs are best
  effort and rely on the Linux run of the same pin.

## Decided (2026-11-29)

The user decided all eight open decisions on 2026-11-29.

1. **SearXNG's browser presentation** (D5): accepted. SearXNG's Chrome TLS impersonation and
   browser `User-Agent` stay for its engine requests, with the disclosure in the app (D8).
   Imperium's own requests stay honest, and challenge-solving engines are still refused.
2. **Default engines** (D5): upstream's defaults **plus Google, Bing and Brave**, all enabled by
   default. This replaces the earlier recommendation, which kept those three off. The bot-wall
   risk is higher, and the persisted suspensions handle it (D5, D9). Stage 4's generator and
   tests reflect it.
3. **Safe search** (D5): `off` by default.
4. **Existing hosted-provider users** (D6): a one-time notice with a one-click switch. There is
   no automatic switch.
5. **The lazy `pwd` import fix upstream** (D1): approved. Root files it on searxng/searxng as a
   separate action, outside this plan's stages. The `pwd` stub stays until a pin contains the
   fix.
6. **Pin channel** (D3): pins ship only through Imperium releases. The signed pins manifest
   stays a revisit condition.
7. **searxng-live in the gate** (D10): it joins the CI gate after two stable weeks (stage 6).
8. **The search engine stays swappable** (D6). The user: "as you design around SearXNG you
   still make the search engine swappable in the imperium user settings".
   - The provider is a user setting (`web.search`, `web.search_fallback`). `local` is the
     default, never the only option. Every existing provider stays selectable, and local
     search can be turned off entirely.
   - The engines inside local SearXNG are user-selectable.
   - The app has a provider picker and an engine list. `imperium config set web.search
     <provider>` stays user-only.
   - Nothing hard-wires SearXNG. A switch needs no reinstall, and removing SearXNG falls back
     to the user's choice, or to none with a clear message.
   - Stages 3 and 4 test switching away and back.

## Revision 2 changes

These come from the plan-gate critic's review of revision 1 (`ebef150a`).

Accepted findings:

1. **Suspensions survive restarts.** The daemon keeps `suspensions.json`, filled from the
   launcher's `/imperium/suspensions` (exact upstream end times) or, failing that, from the
   reason text with upstream's longest duration for that class. The generator leaves suspended
   engines out of `keep_only` until they expire (D5, D9). Stage 3 tests suspend, idle stop and
   restart.
2. **The leftover sweep matches the process.** `instance.json` records the pid with its OS start
   time, the launch id and the port. The sweep requires the pid, the start time, the
   `--imperium-launch` marker and the venv's own script or module path (D4). searxng-live
   proves it on three OSes.
3. **Port squatting.** An owner check runs before any token-bearing request. The listener's
   owning pid must be in the child's tree: `GetExtendedTcpTable`, the `/proc` inode walk, or
   `proc_pidfdinfo` (D4). Stage 3 has an impostor test.
4. **Upstream trust.** The pin must be an ancestor of current `master`. Its age is measured from
   when it reached `master` (`merged_at`, or first seen), not from its dates. The pin PR carries
   the `old..new` diff stat and a signed review note over `searx/network/`, `webapp.py`, the
   kept engines and `requirements.txt`. A security fix skips only the wait (D3).
5. **uv integrity.** The per-platform `UV_SHA256_<target>` comes from astral's `.sha256` files.
   A uv download must match it and GitHub's digest both (D2).
6. **Cap class.** A `search` class row (1 GiB, 32 processes, 512 Linux tasks) is added to
   [resource caps](resource-caps.md#l6-default-caps-per-class) L6, with `Search` in L1's
   `Class`. uv and pip installs run as `command` (D4).
7. **Aligned with #366.** `web` replaces `web.allow_domains` in `WIDENING_SETTINGS`, in
   `rpc/access.rs`, `userOnlySettings.ts` and `runtime_call.rs` together. Tests cover the bare
   `web` table and `web.local.engines`, and stage 4 depends on #366 (D7, stage 4).
8. **One fallback order.** The order is Granian, then waitress, then WSL2 mode on Windows (D1).
   WSL2 has its own lifecycle, cap, owner check and sweep in stage 2b. Installing WSL is a
   separate consented install that Imperium never runs itself.

Adopted improvements:

1. **Install environment allowlist.** `UV_*` and `PIP_*` are dropped, including the Python
   mirror and downloads-list variables. D2 no longer claims the hashes alone fix every byte.
2. **`--only-binary :all:`** for the lock and the sync. SearXNG's own source is the one build.
3. **The egress check** in searxng-live. Two slips are also fixed: D7 now says a same-user
   process can read a child's environment on Windows too, and stage 1 owns
   `scripts/searxng-spike.sh`, while the pin script belongs to stage 2.

## Revision 3 changes

These come from the delta review of revision 2 (`5f896bf7`).

Defects fixed:

1. **The waitress launch now imports the launcher.** `python -I -m imperium_searxng` from
   `run/` could not import the launcher, because `-I` removes the working folder from
   `sys.path`. Both servers now start as
   `<venv python> -I <data>/runtimes/searxng/<commit12>/imperium_searxng.py --serve
   granian|waitress --port <p> --imperium-launch <id>`. The launcher is kept per commit and
   checked before each launch (D2, D4). Revision 4 corrects how both work: `-I` itself adds
   nothing to `sys.path`, so the launcher inserts its own folder there. The check compares
   against the running binary's embedded launcher and rewrites the file on a mismatch.
2. **The marker and the sweep work for both servers.** The launcher starts Granian through
   Granian's Python API, with `working_dir` set to its own folder, so no server command line sees
   `--imperium-launch` (D1). Sweep condition 3 is now "the command line contains the launcher
   script's absolute path" (D4). Stage 3 and searxng-live sweep in waitress mode as well as
   Granian mode, and stage 1 confirms the Granian API's signature.

Improvements:

1. **Suspension limits.** Every `until` is clamped to at most now plus 15 days. Source 2 sets
   `until` only when no entry is active and never extends one. `suspend_reason` is mapped to a
   class before it reaches `suspensions.json` or agent-visible text, and a raw reason, cut to
   200 characters, goes only to the log (D5). Stage 3 tests these.
2. **Download hosts.** D7's list and the egress allowlist now include `github.com`,
   `codeload.github.com`, `objects.githubusercontent.com` and
   `release-assets.githubusercontent.com`.
3. **Risks.** Same-user processes can read the token on every OS. Only Linux's `strace` egress
   check is complete, since 100 ms polling on macOS and Windows can miss short connections.

# 11 — CI/CD and releases

All workflows live in `.github/workflows/`. Logic lives in `scripts/ci/`, so the same commands
run locally and in CI. Third-party actions are pinned to full commit SHAs; Dependabot proposes
updates.

## Workflows

| Workflow            | Trigger                                              | Purpose                                       |
| ------------------- | ---------------------------------------------------- | --------------------------------------------- |
| `ci.yml`            | Pull requests, pushes to `main`, `experimental` and `train/**`, merge queue | Required checks; single gate job `CI gate` |
| `build.yml`         | Called by release workflows and `bundle-check.yml` only | Builds desktop bundles and CLI archives (all OSes, or the ones its `os` input names) |
| `release.yml`       | Tags `v*` (for example `v0.4.0`, `v0.5.0-beta.1`)    | Main-channel GitHub Release                   |
| `experimental.yml`  | Pushes to `experimental` that change more than Markdown under `docs/`, manual run on it | Experimental-channel GitHub pre-release, each OS published on its own |
| `presence-e2e.yml`  | Called by `ci.yml` when plugin approval changes, manual run | Plugin approval end to end with the OS presence check |
| `advisories.yml`    | Weekly, manual run, pull requests that change it | `cargo deny check advisories` over the whole lock file, and an issue for each new GitHub security advisory on a Monty crate |
| `github-live.yml`   | Pushes to `experimental`, weekly, manual run, same-repository pull requests that change it | Read-only check of the GitHub client against the real API (informational) |
| `skill-corpus.yml`  | Weekly, manual run, same-repository pull requests that change the skill loader or its tests | Runs the skill loader over a fresh checkout of the public skills repository (needs the network; informational) |
| `searxng-live.yml`  | Manual run, same-repository pull requests that change the SearXNG pin, launcher, install code or scripts | The managed local SearXNG on three operating systems: the spike against a fake engine, and the real install (informational) |
| `lookup-packs.yml`  | Weekly, manual run, same-repository pull requests that change the lock, the builders or the workflow | Builds the real lookup packs from their pinned upstream artifacts, twice, and checks they are identical and answer lookups (informational) |

### Checks (`ci.yml`)

Jobs run only when the code they check exists (detected by `scripts/ci/detect.sh`), and the
always-running `CI gate` job fails if any job failed, so it can be the single required check.

**Documentation-only changes on a green base skip the build and test jobs.** `detect.sh` lists
the paths a pull request or merge group changes against its base with their status (the same
comparison the presence check uses, without rename detection) and sets `docs_only=true` when every
one is a Markdown file under `docs/` that was added or modified. Nothing builds from or tests
against `docs/`. Everything else is code: other Markdown (`policy/` is compiled into crates with
`include_str!`, `crates/*/schemas/prompts/` is read by tests, crate READMEs can be pulled into
rustdoc, a root `AGENTS.md` is read as project notes), other files under `docs/`, root files and
licences, `.github/**`, `scripts/**` and `harnesses/**`. So is any deletion or type change, and a
rename, which reads as a delete and an add, even within `docs/`.

It then asks `scripts/ci/base-green.sh` whether the commit the change branched from (the merge
base of the base branch and the head, from GitHub's compare API) passed CI. `base_green=true` when
that commit's own `CI gate` check run completed with success (a docs change stacked on a feature
branch), or when it has no finished `CI gate` of its own and exactly one pull request into the same
base branch was merged as that commit, whose `CI gate` on its head completed with success: every
commit on `experimental` is a pull request merged after its gate passed. No finished gate means
none, one still running, or only cancelled ones. Pushes to `experimental` do not cancel a running
CI (`cancel-in-progress` is false), but a queued run is cancelled when a newer push supersedes it,
and a gate that was only cancelled never reached a verdict, so the pull request's gate decides.
Only `CI gate` counts, so an informational check such as `github live check` cannot force a full
run. A gate with any run not yet completed counts as pending (no verdict). A gate that failed or
timed out (even beside a passed one), a pull request gate that was cancelled or still runs, no single matching pull request and any API error give
`base_green=false`. The job reads these with the default token and `checks: read` and
`pull-requests: read`. Only `docs_only=true` with `base_green=true` sets `code=false`; any other
docs-only change runs the full checks. Before this rule docs-only changes always skipped; the
base-green condition is the owner's: a docs-only change is green because the code it sits on is.

On a pull request or merge group the `detect` step runs `scripts/ci/detect-bootstrap.sh`. The
change's own `detect.sh` reports which parts exist and whether the presence test applies, so a
change that adds a part or widens the presence paths gets its own answer; it runs without a base
commit for the API and so says `code=true`. Then `detect.sh` and `base-green.sh` from `BASE_SHA`
(`git show`) decide `code`, `docs_only` and `base_green`, and only those three lines are appended
(GitHub Actions keeps the last value of a repeated output), so a change cannot rewrite its own
classification; a change to `detect.sh` is not documentation under the base's rules either. When
the base commit cannot be read, has no `base-green.sh` (it predates this rule), or its `detect.sh`
fails or leaves one of the three out, the appended lines are `code=true`, `docs_only=false` and
`base_green=false`: the full checks. `scripts/ci/test-detect-bootstrap.sh` tests this. A push to
`main` or `experimental`, a base that cannot be read, an empty diff and a path git has to quote (a non-ASCII name) all give `code=true`: the rule fails
open to more checks. `detect` prints the classification and the first non-docs change in the log
and the step summary.

With `code=false`, `rust`, `deny`, `script-worker`, `limits`, `limits-dbus`, `confine (ubuntu-24.04)`, `web`,
`python`, `python-cas`, `harnesses` and `presence-e2e` do not run; `docs`, `workflows`, `source branch` and
the `CI gate` always do. The `CI gate` (`scripts/ci/gate.sh`, given `toJSON(needs)`) fails when
`detect`, `docs`, `workflows` or `source branch` did not succeed, when `detect` gave `code=false`
without both `docs_only=true` and `base_green=true`, and when a build or test job did not succeed
although its code exists and `code=true`, or ran when it should have been skipped. A job the gate
does not list must succeed, or be skipped on the fast path. `scripts/ci/test-detect.sh` checks the
classification on a scratch repository against a stand-in for `gh` whose JSON goes through the real
`jq`, and `scripts/ci/test-gate.sh` checks the gate; both need `jq`. Any new job that builds or
tests code must gate on `needs.detect.outputs.code == 'true'` and be added to the list in
`gate.sh` with the `detect` output that says its code exists: `test-gate.sh` reads each one-line
`if:` of `ci.yml` that asks for `code == 'true'` and fails, naming the job, when the two differ.

**One OS leg suffices on a pull request into `experimental`** (owner decision 2026-12-15; the
experimental line iterates faster). Merging `experimental` into `main`, pushes (to `main` and
`experimental`) and the merge queue need every leg of every OS green, as before. The OS-specific job
families are `rust`, `script-worker`, `limits`, `python-cas` and `presence-e2e`; every other job
(`docs`, `web`, `python`, `deny`, `workflows`, `harnesses`, `server`, ...) is OS-independent and must
pass on every event.

**macOS legs run only for main, the main merge queue and tags; experimental needs Linux or Windows.**

`needs:` waits for every leg of a matrix job, so a stuck macOS runner would hold a gate that needs
`rust`. Two gate jobs therefore exist, exclusive by their `if:`, and **they have different names**:

| Event | `CI gate` (`gate`) | `CI gate (experimental)` (`gate-any-os`) |
| ----- | ------------------ | ---------------------------------------- |
| Pull request into `experimental` | skipped | runs |
| Everything else (pull request into `main`, push, merge queue) | runs: needs every job, every leg (`scripts/ci/gate.sh`) | skipped |

The names differ on purpose. Branch protection on `main` requires `CI gate`; GitHub counts a skipped
job as success, so a skipped twin of the same name would satisfy the requirement before the real
gate (which waits for every leg, macOS included) has a check run at all. The only check called
`CI gate` is the full gate, which is never skipped on `main`-base events. `experimental` has no
protection, and nothing requires `CI gate (experimental)`; tooling that watches an
experimental-base pull request reads that name (and ignores the skipped `CI gate`). `base-green.sh`
reads both names and ignores skipped runs.

`gate-any-os` needs only the OS-independent jobs (checked by `gate.sh` with `OS_FAMILIES` naming the
families to leave out) and then runs `scripts/ci/gate-any-os.sh`, which polls this run's job list
through the API (`actions: read`, the workflow's own read-only `GITHUB_TOKEN`) every 30 seconds. A
family passes the moment one of its legs succeeds, and the slower or stuck legs are not waited for:
they keep running and report as information. A family fails when all its legs have finished and none
succeeded; the job's 130-minute timeout bounds a family that never gets a green leg. Only like-for-like
legs (the same test on different OSes) form a family: `rust`, `script-worker`, `limits`, `python-cas`
and the presence headless probes. The Linux-only presence end-to-end test (`presence e2e (linux)`, 120
minutes) is not a leg of that family but a required job that must succeed. `scripts/ci/test-gate-any-os.sh`
(no network, no `jq`) and the `OS_FAMILIES` cases of `test-gate.sh` check both halves.

### Stability markers (`stable-markers` job)

After a push to `experimental` (never a pull request, never a fork, always a GitHub-hosted runner), the
`stable-markers` job of `ci.yml` runs `scripts/ci/stable-markers.sh`. For each OS (`windows`, `linux`,
`macos`) whose legs all passed for that commit it moves the lightweight tag
`experimental-stable-<os>` to the commit (a forced `PATCH` of `git/refs/tags/...`, a `POST` when the
tag is missing), and only forward: the commit a marker holds must be an ancestor of the new one (the compare API says `ahead` or `identical`), so rerunning an old run cannot move it back. An OS that failed or did not run keeps its tag on the last commit that passed, and
nothing moves while an OS-independent job failed. The run summary has a table per platform: passed,
failed, not run or not finished, with the commit each tag points at. Only this job holds
`contents: write`; it is `continue-on-error`, so a tag ruleset that refuses the move shows as an error
annotation and does not redden the run (this repository has no ruleset). **A client that tracks
`experimental` should follow the tag of its own OS**, not the branch tip: the tip may be red on
another platform. The updater does not read the markers yet (a later node).

| Job         | Runs when            | Does                                                          |
| ----------- | -------------------- | ------------------------------------------------------------- |
| `docs`      | Always               | markdownlint, relative-link check                             |
| `workflows` | Always               | actionlint                                                    |
| `lint`      | Pull requests, Rust affected | fmt and clippy on the affected packages, before the matrices |
| `rust`      | `Cargo.toml` exists  | fmt, clippy (`-D warnings`), tests on Linux, Windows, macOS   |
| `deny`      | `Cargo.toml` exists  | `cargo deny check` (advisories, licences, sources; `deny.toml`) and the Monty pin check (`scripts/ci/check-monty-pin.sh`) |
| `script-worker` | `Cargo.toml` exists | The script worker and its driver: clippy and tests on Linux x86-64, Linux aarch64, macOS and Windows (on Windows through the daemon's confined launch: the probe runs in the worker's AppContainer and checks that it cannot read a user-only file, a labelled file, the CI runner's own test Credential Manager entry or a loopback port, cannot start a second process or break away from its job, and holds no handle it was not given; the labels cover new and renamed files, and a file moved in keeps its old descriptor, so a user-only file moved in stays closed and one moved from a folder open to containers is logged as the residual), then a release build that logs cold start, binary size and resident memory (`MEASURE` lines in the step summary) |
| `limits` | `Cargo.toml` exists | The resource-cap probes (`imperium-limits`) on Linux, Windows and macOS, Linux inside a delegated cgroup v2 subtree that `sudo` creates with a hard ceiling of its own (`scripts/ci/limits-cgroup.sh`); then, on Linux, the peak tasks and processes of a workspace build and a headless Chromium session (`scripts/ci/limits-measure.sh`). `MEASURE` lines go to the step summary |
| `confine (ubuntu-24.04)` | `Cargo.toml` exists | The CAS confinement profile's tests (`imperium-tools --test confine`) on Ubuntu 24.04, where AppArmor may restrict unprivileged user namespaces: the profile must either work or report `Unavailable` with a reason, never run unconfined. The `rust` job runs the same tests with `IMPERIUM_REQUIRE_CONFINE=1` on Ubuntu 22.04 and macOS |
| `web`       | `package.json` exists | pnpm install (frozen), browsers, lint (ESLint from the root, `eslint.config.mjs`: `prefer-const`, `no-var`, `no-param-reassign`, `array-callback-return` and no module-level `let`), typecheck, test, build, then the end-to-end checks in Chromium and WebKit (`apps/desktop/e2e`) |
| `python`    | `sidecars/media/pyproject.toml` exists | uv sync (locked; the media sidecar, no PyTorch in the default group), ruff, pytest over its stdio protocol with the `fake` pipelines (`scripts/check-python.sh media`) |
| `python-cas` | `sidecars/cas/pyproject.toml` exists | uv sync (locked, no build), ruff check and format, pytest on Linux, Windows, macOS |

The `web` job's end-to-end checks (`pnpm --filter @imperium/desktop e2e`, run by `scripts/check-web.sh`
unless `SKIP_E2E=1`) serve the Vite build and drive the interface in Chromium and WebKit against a
fake daemon (`apps/desktop/e2e/fake-daemon.ts`: a WebSocket JSON-RPC server with the handshake,
the methods the app calls at start, and scriptable `files.*` and terminal fixtures). A script run
in the page stands in for Tauri's native side (`invoke`, events and `Channel`), so the harness
replaces the IPC and checks no access rule: who may call a native command is tested on the native
side. The fake's own checks run with the unit tests (`node --test`), and a `test.fail()` positive
control asserts something the page does not show, so a harness that passes everything is noticed.
The Playwright browsers are cached by Playwright's version.

The end-to-end checks also run the UI touch-up's user journeys (J1 to J16 and J19 in
`apps/desktop/e2e/journeys.spec.ts`; J18 under forced colours, Chromium only), an axe accessibility
pass after each journey (`e2e/a11y.ts`; serious or critical violations fail unless listed as known
with the stage that fixes them) and the reduced-transparency check (`e2e/transparency.spec.ts`).
Each journey's end state is captured in the theme and size matrix and uploaded as the `e2e-matrix`
artefact (`e2e-traces` excludes it). See `apps/desktop/e2e/README.md`.

On Linux the `rust` job's tests also exercise how the daemon identifies the desktop app for plugin
approvals ([06](06-extensibility.md#plugin-marketplaces)): pidfds from the socket (`SO_PEERPIDFD`,
kernel 6.5 or later; the runner's kernel is newer) and the namespace check, whose test makes a
`sleep` in another mount and pid namespace with `unshare`, unprivileged where user namespaces are
allowed, else through the runner's passwordless `sudo`. Where neither works that test fails on CI
(the `CI` variable is set) and prints a `skipped:` line elsewhere. On Windows they exercise the
held process handle (an exited peer, a process created after the accept, the image path) and
U7: a test build without the compile-time `IMPERIUM_SIGNED_BUILD` constant counts nothing, and
a child test run with that variable set, a file of that name beside the binary and
`ProgramFiles` pointed at its folder counts nothing either. No workflow sets the constant yet:
it belongs to the Windows Authenticode signing step, which does not exist.
On macOS they connect a `python3` child over a Unix socket and check its audit token: the code
path, `WEBVIEW2_*` and `DYLD_*` variables in its environment, an exited peer, and a peer started under
`sandbox-exec`; a missing `python3` or `sandbox-exec` fails on CI and skips elsewhere.

The presence check's unit tests run in the same job: an injected provider's answers (passed is
`counted`, unavailable `dialog-only`, refused nothing), a presence field a client adds to
`plugins.approve` being dropped, polkit's answers mapped, and on Linux a real polkit query for an
action that is not installed, which must be unavailable. On macOS and Windows the real provider
runs only on CI (the `CI` variable), since elsewhere it would prompt whoever runs the tests.

**Resource caps.** The `limits` job runs `imperium-limits`' tests on the three systems (on Linux
in a delegated cgroup that `sudo` creates). The `limits-dbus` job runs the daemon's cgroup
setup against a real systemd user manager (`scripts/ci/limits-dbus.sh`): from a root-owned cgroup, from a
`systemd-run --scope` and with `busctl` failing or slow. The check scripts run their tests in a
cap unit (`scripts/limited.sh`; see [resource caps](05-tools-and-isolation.md#resource-caps-implemented-in-part)).

### Faster pull request checks and the merge train

Four things keep CI time down without lowering what a merge needs to pass.

- **Affected packages only.** On a pull request, `scripts/ci/affected.py` (run by `detect`, from
  `cargo metadata --no-deps` and `git diff`) lists the Rust packages the change touches plus
  everything that depends on them, normal, dev or build edges, transitively. `rust` runs clippy and
  the tests for those packages only (`IMPERIUM_RUST_PACKAGES` in `scripts/check-rust.sh`), and the
  specialised jobs (`script-worker`, `limits`, `confine (ubuntu-24.04)`, `sandbox-noble`,
  `limits-dbus`) run only when one of their crates is in the set. A skipped job reports as skipped,
  which `CI gate` accepts exactly when `detect` says nothing affected it (`gate.sh`). Everything
  runs when the change touches `Cargo.lock`, a root `Cargo.toml`, the toolchain files, `.github/`,
  `scripts/`, `.config/`, the protocol crate, or any path outside a package that is not known to
  be Rust-free (`docs/**/*.md`, the desktop's TypeScript, `packages/`). Tests that read files
  across a package boundary are covered by a table in the script (`EXTRA_READERS`: for example the
  top-level `docs/*.md` also affect `imperium-core`, and the desktop's TypeScript affects
  `imperium-desktop`), and the packages whose tests scan the whole workspace (`imperium-tools`,
  `imperium-github-fake`, `imperium-cloud-fake`) run whenever anything is affected.
  `scripts/ci/test-affected.sh` fails when a new `include_str!`, `include_bytes!` or
  `CARGO_MANIFEST_DIR` `..` read is not covered. On a pull request `detect` runs the script from
  the base commit, not the change's own copy, so a change cannot alter its own classification; a
  base without the script runs everything. Pushes to `main`, `experimental` and `train/**`, merge
  groups and any error in the script run everything.
- **Lint first.** On a pull request the `lint` job (formatting and clippy on the affected packages,
  one Linux runner) runs before the `rust`, `script-worker` and `limits` matrices, which `need` it.
  `CI gate` accepts `lint` as success or skipped (it is skipped on pushes).
- **Caches.** Hosted runners compile through sccache (`.github/actions/sccache`, the GitHub cache
  backend, with `SCCACHE_IGNORE_SERVER_IO_ERROR=1` so a cache outage falls back to plain
  compilation) on top of `Swatinem/rust-cache`; the self-hosted runner skips sccache. The workspace
  tests run under `cargo nextest` (pinned in `ci.yml`; limits for the tests that share a browser,
  Landlock or Docker are in `.config/nextest.toml`) plus a separate `cargo test --doc` for the
  packages that have a library, because nextest does not run doctests; without nextest
  `check-rust.sh` falls back to `cargo test`. The `terminal` test binary has its own harness and
  follows nextest's custom-harness contract (`--list --ignored` lists nothing). The jobs with `--test-threads` settings keep `cargo test`.
- **Merge train.** `experimental` has no branch protection and GitHub's merge queue is not
  available on this account, so ready pull requests land through a train: the `merge-train` script
  of the Imperium Doctrine plugin merges their heads with `--no-ff` into a `train/<timestamp>`
  branch, pushes it, waits for CI, then squash-merges the pull requests in order (bisecting a red
  train) and deletes the branch. See that plugin's documentation for its use. This repository
  provides the other half: `ci.yml` runs on every push to `train/**` with the **full** matrix (no
  narrowing, all three operating systems and every specialised job), on GitHub-hosted runners only.
  A train push never reaches the `imperium-local` runner: a push by the owner proves who pushed,
  not whose code the branch holds, and a train can contain the heads of fork or Dependabot pull
  requests. Only the owner's own same-repository pull requests use the local runners.

**Which runner runs what.** For a pull request from this repository by its owner, `ci.yml` routes
each job to a self-hosted runner where it can run; every other event (forks and bots, pushes to
`main`, `experimental` and `train/**`, merge groups) runs the whole workflow hosted. Each `runs-on`
is `(owner's own pull request) && local runner || hosted label`.

**Kill switch and guard.** Every self-hosted `runs-on` also requires the repository variable
`IMPERIUM_LOCAL_RUNNERS` not to be `off`. To send every job back to the hosted runners at once,
with no commit: `gh variable set IMPERIUM_LOCAL_RUNNERS --body off` (and `gh variable delete
IMPERIUM_LOCAL_RUNNERS`, or set it to any other value, to turn the local runners back on). The
`workflows` job runs `scripts/ci/check-runner-routing.py`, an allowlist over every
`.github/workflows/*.y*ml` (parsed as YAML, so quoting and comments cannot hide anything). Each
job's `runs-on` must be exactly one of: a hosted label (`ubuntu-*`, `windows-*`, `macos-*`);
`${{ matrix.X }}` where every value of X, `include` entries too, is a hosted label; or
`${{ (owner-pull-request condition && kill switch) && L || F }}`, where L is one `fromJSON` list or
quoted label made only of `imperium-local` / `imperium-local-linux` (or `matrix.X` whose values are
local or hosted labels, which is how matrix jobs give their Windows leg `runner: "imperium-local"`)
and F is a quoted hosted label or a hosted `matrix.X`, with no other `||`, `&&` or function.

**The guard depends on a repository setting.** On `pull_request` events GitHub runs the workflow
file from the pull request's own merge commit, so a fork's pull request carries its own `ci.yml`
and its own copy of `check-runner-routing.py`: the guard cannot stop a fork that writes
`runs-on: imperium-local` itself. The control that does is the repository setting "Require approval
for all external contributors" (the API's `fork-pr-contributor-approval` =
`all_external_contributors`), which holds every fork run until the owner approves it. Keep it on,
re-check it from time to time, and never approve a fork run whose diff touches `.github/` or
`scripts/`: an approved run of such a change would execute on the owner's machine.

**Accepted risk: the Windows runners run as the owner.** The owner decided on 2026-12-14 to keep
the Windows runners running under the owner's own account. A step on them can therefore reach the
owner's logged-in `gh` token (scopes `repo` and `workflow`, among others), including through
third-party code that `pnpm install`, build scripts and `uv` run. That is why only the owner's own
same-repository pull requests route to them and everything else runs hosted, and why the fork
approval setting above must stay at "Require approval for all external contributors".
Anything else fails: lists, default labels such as `windows` or `Linux`, `format()`, `toJSON`, and
`vars` or `needs` outputs. It also fails when `self-hosted` or a local label appears anywhere else
in a workflow (env, outputs, inputs, `with:` of a reusable workflow, an unused matrix axis). A
job-level `uses:` must name a workflow of this repository (`./...`), whose own file is checked too,
and a duplicate mapping key anywhere fails the parse. The
runners carry only the custom labels (they are registered without the default ones), so no label a
job could name by accident reaches them. `scripts/ci/test-check-runner-routing.sh` runs each bypass
found so far (weakened guards, a label in the fallback or an inner `||`, a quoted `#`, default and
computed labels, matrices, env, a `.yaml` file) and requires the guard to catch it.

| Job | Local runner for an owner pull request | Stays hosted because |
| --- | --- | --- |
| `docs`, `web`, `python`, `source` | `imperium-local` (Windows; the jobs set `shell: bash`) | |
| `detect` | none | its scripts need `jq`, which the Windows runner does not have |
| `lint` | none | installs Linux packages with apt (`install-linux-deps.sh`) |
| `rust` | Windows leg: `imperium-local` | the Linux leg needs Landlock, Docker, bubblewrap, Chrome and the apt packages; the macOS leg |
| `script-worker` | Windows leg: `imperium-local` | the Linux, arm and macOS legs (see below) |
| `limits` | Windows leg: `imperium-local` | the Linux leg needs a delegated cgroup subtree (sudo, systemd) and Docker; the macOS leg |
| `python-cas` | Windows leg: `imperium-local` | the Linux and macOS legs (see below) |
| `workflows`, `deny`, `harnesses` | none | Docker-based actions (actionlint, cargo-deny), Linux containers only |
| `confine (ubuntu-24.04)`, `sandbox-noble`, `limits-dbus` | none | a specific Ubuntu image, AppArmor, systemd and D-Bus |
| `presence-e2e`, `CI gate` | none | the OS presence check on all three systems; the required gate stays hosted |
| `lookup-packs`, `skill-corpus`, `github-live`, `searxng-live`, `advisories`, `build`, `presence-live` | none | Linux jobs stay hosted (see below) |

`imperium-local` (the Windows runners) has Git Bash first on its PATH with `python3`, `gh`, `pnpm`,
`node`, `uv`, `cargo` and `docker`, but no `jq`; jobs that need `jq` stay hosted until it is
installed.

`imperium-local-linux` is available, unused until Landlock enforcement is confirmed. It is an
ephemeral Docker container (Ubuntu 22.04, a non-root user `runner` without sudo, no host mounts, no
Docker socket) with gcc, build-essential, curl, git, python3 (no PyYAML), tar, unzip, xz, jq,
pkg-config, bubblewrap, libssl-dev and libdbus-1-dev, and no node, uv, cargo, sudo, Docker, `pwsh`
or Chrome. The Linux legs whose tests skip, or report "not enforced" as success, without Landlock
(`script-worker`, `python-cas`) would silently lose coverage there, and the rest use `sudo apt`
(`install-linux-deps.sh`, Playwright's `--with-deps`) or need those tools, so every Linux job runs
hosted today.

The Windows runners have no PowerShell 7 (`pwsh`): `taiki-e/install-action`, whose Windows path
needs it, runs only on hosted runners, and the local runner downloads the official `cargo-nextest`
release archive, checks its pinned SHA-256 and moves the binary into `~/.cargo-tools` (outside the cached `CARGO_HOME/bin`, which `rust-cache` empties of
anything it did not restore).

### Presence end-to-end (`presence-e2e.yml`)

`ci.yml` calls it as its `presence-e2e` job when the change touches any of: in `imperium-core`,
`app_identity/`, `plugin_records.rs`, `rpc/config.rs`, `server.rs` and `plugin_install.rs`;
`imperium-extensions`' `plugins.rs` and `plugins/`; `imperium-ipc`; the app's `plugin_approval.rs`, `main.rs`,
`capabilities/`, `tauri.conf.json` and `linux/` (the polkit action); `scripts/ci/presence-e2e/`,
`scripts/ci/detect.sh` and `scripts/ci/install-linux-deps.sh`; `presence-e2e.yml` and `ci.yml`; and
`Cargo.lock`. `scripts/ci/detect.sh` compares the change with its base (the pull request's base,
the merge group's base or the pushed-over commit) without rename detection, so moving a watched
file lists its old path and still runs the test, and it runs the test when the base cannot be
read. `scripts/ci/test-detect.sh`, run by the `detect` job first, checks that on a scratch
repository: a rename of a watched file, an edit of one and an unknown base run it; an unrelated
edit does not. The `CI gate` job needs it, so it **gates merges** whenever it runs;
otherwise it is skipped and the gate passes. It can also be run by hand. It runs only then because
its Linux job builds the release daemon, CLI and desktop app.

- **Linux** (`ubuntu-24.04`): `scripts/ci/presence-e2e/build.sh` builds the three release
  binaries into `target/release` (release, since only a release daemon records `counted` and
  `dialog-only`; a debug one records `dev`), and `run.sh` sets up what a desktop has: Xvfb, a
  session bus with the accessibility bus, polkitd with the action file installed, and a throwaway
  password for the runner's user. `drive.py` then starts the daemon on a scratch home, adds a
  folder marketplace, and drives the app through `tauri-driver` (WebKit's WebDriver), calling the
  app's own `plugin_approve` from its main window. It answers the native dialog by pressing its
  buttons through AT-SPI, reads the dialog's text, and answers polkit through `pkttyagent`
  registered for the daemon's process, in a terminal of its own. Scenarios: approve with polkit
  passing (`counted`; the dialog names the plugin and shows the hook and hash, and polkit's
  prompt is the action's message); *Cancel* on page 2 of a
  plugin with 91 hooks (pages titled "page i of n", nothing installed); polkit refusing a wrong
  password (installed, withheld, nothing recorded); no authentication agent (`dialog-only`); the
  action file removed while an agent runs (`dialog-only`, polkit never asked); and the app started
  with `LD_PRELOAD` (refused with its name, no dialog, nothing sent); and the **Plugins window's
  trust UI**, driven in the same app session through WebDriver (clicks and reads of the page's own
  elements): open the window, the plugin's detail and trust view (the hook and the hash listed),
  *Approve and install* (the native dialog, polkit, `counted`), off and on for the environment (the
  user's view unchanged) and for the user, an update from the marketplace shown in the trust view and
  taken with *Update without approving* (withheld, not approved), *Approve* from the row (`counted`
  again), uninstall and *Undo*. Each one checks the command's answer or the page, and `imperium
  plugin list`. The logs (daemon, CLI, agents, tauri-driver) are
  kept as the `presence-e2e-logs` artifact. With `live` the job runs the
  [live scenario](#live-official-marketplace-presence-liveyml) alone.
- **macOS and Windows** (`headless`): runs `imperium-ipc`'s presence tests with their output
  shown, so the log records what LocalAuthentication and Windows Hello answer on a runner with
  nobody at it; neither may pass, and Windows must say Hello is unavailable.

### Live official marketplace (`presence-live.yml`)

The scenarios above use a folder marketplace. This one uses the real
`anthropics/claude-plugins-official`, the built-in default. It calls `presence-e2e.yml` with
`live: true`, which runs the Linux job (the macOS and Windows jobs are skipped) with
`E2E_LIVE=1`, so `drive.py` runs its `live()` scenario instead of the folder ones, on a fresh
home:

1. The official marketplace is listed as built in and read from nothing (no download yet).
2. `imperium plugin marketplace refresh` clones it. **U1 check:** the clone's origin is
   `https://github.com/anthropics/claude-plugins-official`, it holds
   `.claude-plugin/marketplace.json` whose `name` is `claude-plugins-official`, the daemon's
   commit is the clone's `HEAD` and its plugin count is the manifest's. The commit is recorded
   (the remote's `HEAD` is logged beside it, since it may move during the run).
3. `imperium plugin browse` lists it; the live source types are counted and logged (what the
   parser leaves out is a follow-up in the [plan](plans/plugin-marketplace.md#stage-11-agents-docs-and-close-out)).
4. The first of `explanatory-output-style` and `learning-output-style` (small plugins that
   live in the marketplace's own repository and run one hook; `E2E_LIVE_PLUGINS` overrides the
   list) that is still offered with a hook is inspected: the output must show the marketplace's
   commit and a content hash.
5. It is installed and approved through the app's native dialog (which must show that hash)
   and polkit, as in the folder scenarios, and `imperium plugin list` must show it on with
   `origin: marketplace; approval: counted` and the marketplace's commit.

The evidence (the marketplace's commit, plugin, content hash, approval kind and the source
type counts) is written to `live-evidence.json` in the `presence-e2e-logs` artifact and to
the job summary.

**First run** (2026-11-24, the pull request that added it, Actions run 45348457592): the
marketplace was at commit `5cec6716767283f4675a05f5f8855b5b49c81783` (the remote's `HEAD` at the
end of the run was the same), 317 plugins; `explanatory-output-style@claude-plugins-official`
(content hash `39ad85b735b90390d00c45390dccf68ad64bfd98a8531366ed46ec03c9041a62`) was inspected,
installed and approved through the native dialog and polkit, and `imperium plugin list` showed it
`origin: marketplace; approval: counted` at that commit. Source types counted: 55 `path`, 159
`url`, 4 `url` with a `path`, 98 `git-subdir`, 1 `command`.

**It does not gate merges.** It needs the network and a repository this one does not control, so
a failure can be the marketplace's (a renamed plugin, a moved repository, GitHub being slow),
not a regression. It is not called by `ci.yml`; it runs on a weekly schedule (Monday 03:17 UTC),
by hand (`workflow_dispatch`), and on a pull request only when the harness or the workflow
itself changes, where it shows as its own check. A scheduled failure is a prompt to look at the
marketplace, not at a pull request.

### GitHub live check (`github-live.yml`)

The GitHub client in `imperium-github` is tested in CI against a fake server
(`imperium-github-fake`), which only proves the client agrees with the fake. This job runs
`crates/imperium-github/tests/live.rs` (`cargo test -p imperium-github --test live -- --ignored`)
against the real API with the workflow's `GITHUB_TOKEN`, to catch GraphQL documents or REST
shapes GitHub does not accept. It asserts, on `Densetsu152637/Imperium-AI`:

- `pr_status` on merged pull request #266: state `MERGED`, a 40-hex head SHA, a node id,
  checks that parse, known `mergeable` and `reviewDecision` values, and that the `rateLimit`
  cost and remaining points were parsed.
- `review_threads` on fixture pull request #271, which is closed, never merged, and keeps its
  branch `fixture/review-thread`: one change to a scratch doc with one review comment. The test
  fails (it does not skip) if the pull request has no threads, so do not delete or edit it.
- `repo_merge_settings` equals the repository's real flags, pinned in the test (squash, merge
  commit and rebase on, auto-merge off; update the pin if the repository settings change). A
  token without push access is not sent the flags (the first run found this); the client
  reports that as an error, and the check accepts it as a pass with a note.
- `collaborator_permission` for the owner: write access (the test prints `BRANCH=ok`), or, if the
  workflow token is refused, a 403 carrying GitHub's "Resource not accessible by integration"
  (`BRANCH=403`); any other refusal fails. The branch that ran is in the job summary.
- The mutations `EnableAutoMerge`, `DisableAutoMerge` and `ReplyToThread`, sent with bogus ids
  so nothing changes: each must fail as "could not resolve" or "not accessible", not as a
  parse or validation error.
- `failing_prs` (`Viewer` then `SearchPrs`): the login resolves and the search parses. The
  workflow token (an installation token) has no user `viewer` (GitHub answers with the app, or
  "not accessible"), so there the test accepts that clean refusal and prints `VIEWER=refused`; with the personal token it must
  print `VIEWER=ok`.
- On every error, the token does not appear.

**Optional personal token.** The workflow token cannot read the merge flags or the owner's
permission. If the repository secret `LIVE_READ_PAT` exists, pushes, the weekly run and
`workflow_dispatch` use it instead (never a pull request), and then the owner must be able to
write and the merge flags must be readable and equal the pinned ones. It may be a fine-grained
personal access token limited to this repository with Metadata: read and Pull requests: read;
creating it is the maintainer's choice, nothing in the repository does so.

Permissions are `contents: read` and `pull-requests: read`. It never runs for a pull request
from a fork (the job's `if` checks the head repository) and has no `pull_request_target`
trigger. The job is `continue-on-error: true`, so a failure shows but does not fail the run;
remove that line after it has passed twice. A failure is a prompt to look at GitHub's schema or
the pinned values, not at a pull request.

## Release channels

There are two channels, each with its own branch, workflow, and update feed.

| Channel      | Source                              | Version                      | Release                                                        |
| ------------ | ----------------------------------- | ---------------------------- | -------------------------------------------------------------- |
| Main         | Tag `vX.Y.Z` on `main`              | `X.Y.Z`                      | `vX.Y.Z (main)`, marked latest                                 |
| Main (pre)   | Tag `vX.Y.Z-beta.N` etc.            | `X.Y.Z-beta.N`               | `vX.Y.Z-beta.N (main)` pre-release; not offered by the updater |
| Experimental | Each push to the `experimental` branch | `X.Y.<run>-experimental` | `vX.Y.<run>-experimental` pre-release (for example `v0.2.9-experimental`) |

Each channel keeps one release. After a new release is published,
`scripts/ci/prune-releases.sh` deletes the channel's older releases and their tags: a new
experimental build replaces the last one, a stable main release replaces every other main
release, and a main pre-release replaces only the last pre-release (so the stable release the
main update feed points at stays). Deleting after publishing means the feed never points at
nothing. Runtime-pack releases are never touched. On the experimental channel an older release
also stays while it holds the newest build of some OS (below).

**Experimental: each OS on its own.** `experimental.yml` builds Linux, Windows and macOS as three
separate calls of `build.yml` and publishes each OS as soon as its own bundles are built and CI
has passed it, without waiting for the other OSes: Linux usually lands in 10–18 minutes, Windows
in 20–26, macOS (Apple silicon only, below) after its single-architecture build.

**macOS experimental builds are paused and macOS ships from main.**

**CI per OS.** One `CI result (<os>)` job per OS (`scripts/ci/ci-os-status.sh <sha> <os>`,
read-only, `actions: read`) waits, while the bundles build, for the `CI` workflow run of the same
push and applies `scripts/ci/ci-os-verdict.sh`, **the canonical per-OS CI rule**:

- A job belongs to the OS its name names (`windows`, `macos`, `ubuntu` or `linux`, as in
  `rust (windows-latest)` or `presence-e2e / presence e2e (linux)`). A job naming no OS (`docs`,
  `web`, `deny`, ...) is shared and counts for every OS. Every `CI gate*` job and
  `stable-markers` are left out: they aggregate other jobs rather than check anything.
- A job is fine when it finished as success, skipped or neutral (skips come from CI's own change
  detection, so an OS whose legs were all skipped passes). An OS fails as soon as one of its jobs
  or a shared job finished any other way (failure, cancelled, timed out, ...).
- An OS passes when all those jobs finished fine and no more can appear: when the run has
  finished, or when every job of `ci.yml` (`scripts/ci/ci-expected-jobs.sh` lists them) has been
  created, since each needs only `detect`. A slow macOS leg therefore holds back neither Windows
  nor Linux. A finished run with no job for an OS fails it, and an OS still undecided after 150
  minutes counts as failed. The early pass relies on every job of `ci.yml`, and of the workflows
  it calls (`presence-e2e.yml`), needing only `detect` or nothing, which
  `test-experimental-publish.sh` checks; a job list that is empty or lacks `detect` allows no
  early pass, and the OS waits for the whole run.

**macOS legs run only for main, the main merge queue and tags; experimental needs Linux or Windows.**

An OS that did not pass is not published for that version (the run summary says why), and its
installs stay on their last good build. The stability markers (`experimental-stable-<os>`, the
`stable-markers` job on branch `ci/macos-nonblocking-experimental`) should apply this same rule
by calling `ci-os-verdict.sh`, so a marker and a publish never disagree.

**Creating and joining the release.** The OSes of one version can publish at the same time, and
a job can be rerun. The job that creates the version's tag (an atomic API call, so exactly one
does) creates the release: it makes a draft marked as its OS's, uploads its files into it and
publishes it, so installs never see a half-uploaded release. Every other job waits for the
published release and uploads into it. Recovery is idempotent
(`scripts/ci/publish-experimental.sh`):

- If another release of the tag was published first (a takeover, below), the creator deletes its
  draft and uploads into that release instead of failing.
- A rerun that finds its own OS's draft (its earlier attempt stopped) uploads into it and
  publishes it.
- A tag with no release and no draft for about three minutes (the creator stopped at once), or
  with only drafts older than 25 minutes (it stopped while uploading), is taken over: the waiter
  makes its own draft and publishes it. Publishing is first come, first served; a later publisher
  deletes its draft and uploads into the winner. Pruning deletes leftover drafts once they are
  older than the same 25 minutes (a younger one may belong to a job still uploading), and every
  draft of an older version.
- A failed upload fails the job: nothing after it is uploaded, its draft is not published (a rerun
  finishes it) and no feed or checksum part is written, so the feed never names a missing file.

**To verify on the first hosted run** (root watches it): this rests on two GitHub behaviours not
yet observed. First, that publishing a draft (`PATCH draft=false`) is refused while the tag
already has a published release, so one tag never has two. Second, that `gh api` then prints the
error code `already_exists` on stderr, which `xgh_publish` (`scripts/ci/experimental-gh.sh`)
reads. If the second fails, the losing job exits 1 instead of joining; a rerun recovers it by
uploading into the published release. If the first fails, a race could leave two published
releases for the tag. Check the run's release list after the first push that publishes several
OSes at once, or publish two drafts of a scratch tag in a fork.

Each OS uploads its bundles first and only then its two parts, `feed-<os>.json` (its updater
entries) and `SHA256SUMS-<os>`, so no part names a file that is not there yet. It then rebuilds
the release's `latest.json`, `SHA256SUMS` and notes from every part present
(`scripts/ci/experimental-merge.sh`, which also drops a feed entry whose installer is not among
the release's assets), reading them back until they match: whichever OS writes last reads back
and corrects a file written from fewer parts. The notes list the OSes the release holds.

`latest.json` keeps the updater's format, one version with an entry per platform, and lists only
the platforms whose OS has published that version. It cannot point a missing platform at its
previous build: the feed has one version, so that install would be offered its own build again
and again. An install following experimental whose platform is not in the newest release's feed
stays on its build: builds from this change on report it as up to date (the updater's
`TargetNotFound`/`TargetsNotFound`); older builds report a failed check and retry after an hour,
until their OS arrives. On main a missing platform stays an error, since a main release must
carry every platform, and a switch to experimental says the channel has no build for this
platform. Pruning keeps, besides the new release, the newest release that holds each OS's build
(`SHA256SUMS-<os>`; a release from before this split holds every OS), so an OS whose build did
not pass CI keeps its last good build downloadable. It also deletes drafts of an already
published tag or of an older version, and touches only tags of the form `vX.Y.N-experimental`
(or the older `vX.Y.N-experimental.M`) (`scripts/ci/experimental-prune-plan.sh`).

Experimental macOS builds are Apple silicon (`aarch64-apple-darwin`) only, which halves the
slowest build; `release.yml` keeps the universal build for main releases. The experimental feed
therefore has a `darwin-aarch64` entry and no `darwin-x86_64` one: Intel Macs on the experimental
channel stay on their last experimental build (switching them to main gets universal builds).

**macOS experimental builds are paused and macOS ships from main.**

Pushes that change only Markdown under `docs/` (CI's documentation fast path) start no
experimental build. `scripts/ci/test-experimental-publish.sh` tests the matrix, the CI verdict,
the job list, the feed merge, pruning and the publisher itself (against a fake GitHub in which
creating a tag and publishing are atomic: three OSes at once, a creator that loses the publish,
an own draft, a stale draft and an orphaned tag) on fixtures (`scripts/ci/fixtures/experimental/`)
in the `prepare` job, before anything publishes. The experimental run itself still runs one at a time (`concurrency:
experimental`), so a later push waits for the earlier run's publishing to finish.

`X.Y.Z` is the version in `apps/desktop/src-tauri/tauri.conf.json`. Experimental builds keep its
`X.Y` and use the experimental workflow's run number as the patch, so every experimental build
is newer than the last. `release.yml` ignores `-experimental` tags.

The version is **0.2.0**, set when the final cleanup was merged;
experimental builds are `0.2.<run>-experimental`. It is declared in the Cargo workspace
(`Cargo.toml`, which every crate and the Tauri shell inherit, and the path dependencies'
versions), `apps/desktop/package.json` and `apps/desktop/src-tauri/tauri.conf.json`, and the
desktop and phone clients send it in their handshake. `PROTOCOL_VERSION` is separate and moves
with the protocol ([02](02-architecture.md)); the mods, `packages/protocol`, `packages/mod-sdk` and `packages/client` keep their own versions.

**Build version.** `imperium --version` and `imperium-core --version` print the release tag and
the short commit, for example `imperium 0.2.281-experimental (223a0d02)`, so an eval run can
record which build it ran on; the daemon reports the same string as its version in the
handshake (Settings → About shows it), as does the CLI's own handshake peer, and headless output records it as `imperium_version`.
`build.yml` sets `IMPERIUM_BUILD_VERSION` (the version without its `v`) and
`IMPERIUM_BUILD_COMMIT` for the build jobs from its `version` and `commit` inputs, which
`experimental.yml` fills from the computed version and the built commit and `release.yml` from
the tag and `github.sha`. `build-support/build_version.rs`, included by the `build.rs` of
`imperium-cli` and `imperium-core`, turns them into the string. A build without them (a local or
pull-request build) is `0.2.0-dev (<commit>)`, the commit from `git rev-parse` or `unknown`
when the sources are not a checkout. `git` runs from the crate's own directory, and the commit
is used only when that directory is inside the repository's top level and the crate's
`Cargo.toml` is tracked, so a source archive unpacked inside another repository prints `unknown`,
not that repository's commit. The script reruns when `HEAD`, the branch's ref or `packed-refs`
changes; it names only paths that exist, because Cargo treats a missing one as always stale (a
`git gc` or `git pack-refs` removes the loose branch ref) and would otherwise rebuild every time.

### Desktop updates

The desktop app updates itself. It checks on a schedule, downloads a newer build in the
background, and installs it when the app quits; the title bar offers **Restart to update** to
install it at once. **Settings → Updates** (also opened by the version button in the title bar)
shows the installed version, when it last checked and when it checks next, and has two buttons:
**Check for updates** (checks now; a newer build downloads and waits for a restart) and **Check
and install** (checks now and, when a newer build exists, downloads it, installs it, and
restarts). It also chooses the channel (main or experimental) and the schedule:

- **Check automatically:** every day (the default), every 7 days, or every 28 days. The interval
  runs from the last *successful* check, whose time is saved (`update.json` in the app's config
  folder), so it holds across restarts: an app opened after the interval has passed checks about
  20 seconds after it starts. A failed check is retried after an hour. Waits are measured against
  the clock in steps of at most 15 minutes, so time the computer spent asleep counts.
- **Check for updates when the computer starts:** registers Imperium to start when the user signs
  in, with `--background-update`. Started that way the app opens no window and does not start
  the daemon: it checks the channel once, installs a newer build if there is one (stopping the
  bundled daemon first, and without starting the new version), and exits. The login entry is
  made with [`tauri-plugin-autostart`](https://crates.io/crates/tauri-plugin-autostart) (2.5,
  for Tauri 2): a per-user `Run` registry value on Windows, a LaunchAgent on macOS, an XDG
  autostart entry on Linux, the same mechanisms `imperium daemon autostart` uses. It is named
  "Imperium update check", so it never replaces the `Imperium` entry that command makes for the
  daemon. Development builds neither register nor check on their own.

Both are app settings, kept in the interface's `settings` document (`updateIntervalDays`,
`checkUpdatesAtLogin`); the interface passes changes to the native side
(`update_set_schedule`), and the app reads the document again at every start, before any
window opens, and adds or removes the login entry to match.

**Channels and switching.** A build belongs to the channel its version names (a `-experimental`
suffix means experimental, anything else main), so the installed build's channel is known after
a restart without being stored; the chosen channel (`channel` in `update.json`) defaults to it.
Within its own channel the updater never downgrades: only a higher version is offered. After the
user picks the other channel, the next check targets that channel's newest release even when its
version number is lower than the installed one (a main build `0.2.0` is lower than
`0.2.163-experimental`), in both directions. That build is offered, not downloaded: Settings →
Updates says it will install the *channel* build *version* (and that it is an older version
number when it is) and asks for confirmation (`update_switch_install`). Nothing is installed on
quit or by a login check while a switch waits. Once the switch is installed the running build
carries the new channel's version, the chosen and installed channels match again, and the
no-downgrade rule resumes. When the chosen channel has no release (or its release has no
`latest.json`) the status says so. When an install follows experimental and the newest release's feed has
no entry for its platform (that OS has not published the version yet, or an Intel Mac; see
"Experimental: each OS on its own"), the app stays on its build and reports it as up to date. A
switch to experimental reports that the channel has no build for this platform, and a main feed
without the platform stays a failed check. The signature check and the feed handling are the same for a
switch.

Each release carries `latest.json`, written by `scripts/ci/updater-manifest.sh` from the signed
installers: the AppImage on Linux, the NSIS installer on Windows, and the `.app.tar.gz` on
macOS (deb, rpm, and MSI installs do not self-update). The app finds its channel's newest
release through the GitHub releases API and checks the installer's signature against the
public key in `tauri.conf.json`. The matching private key is the `TAURI_SIGNING_PRIVATE_KEY`
secret; a build without it publishes no `latest.json`, and installs simply see no update.
Losing the key means installed apps can no longer update, so keep a copy outside GitHub.

## Platform bundles

| Target            | Runner             | Desktop bundles                | CLI archive                            |
| ----------------- | ------------------ | ------------------------------ | -------------------------------------- |
| Linux x86_64      | `ubuntu-22.04`     | AppImage, deb, rpm             | `imperium-linux-x64.tar.gz`            |
| Linux aarch64     | `ubuntu-22.04-arm` | AppImage, deb, rpm             | `imperium-linux-arm64.tar.gz`          |
| Windows x86_64    | `windows-latest`   | MSI, NSIS (`.exe`)             | `imperium-windows-x64.tar.gz`          |
| Windows arm64     | `windows-11-arm`   | NSIS                           | `imperium-windows-arm64.tar.gz`        |
| macOS universal   | `macos-latest`     | `.app`, DMG                    | `imperium-macos-universal.tar.gz`      |
| macOS arm64 (experimental only) | `macos-latest` | `.app`, DMG              | `imperium-macos-arm64.tar.gz`          |

- Each desktop bundle is a complete install: `build-desktop.sh` builds `imperium-core`, the
  `imperium` CLI and code mode's script worker `imperium-script` (which the daemon finds beside
  itself; [05](05-tools-and-isolation.md#programs-run_script-the-interpreter-worker-implemented-in-part))
  for the target and ships them beside the app (Tauri `externalBin`; the app's
  own executable is `imperium-desktop` so the CLI's name stays free), with the bundled
  `policy/` workflow pack and `pets/` as resources. When no daemon answers, the app starts the
  bundled one in the background with `IMPERIUM_RESOURCE_DIR` pointing at those resources and
  its log in the app's log folder; it keeps running after the window closes. Before an update
  installs, the app stops that daemon (only if it is the bundled one), and the Windows
  installer's hooks (`src-tauri/windows/hooks.nsh`) stop it before replacing or removing files.
  An update over an existing install also replaces the bundled `mods`, `pets` and `policy` folders
  whole and removes the pre-rename `imperiumd.exe`, so nothing an older version shipped lingers;
  the user's settings and data are left alone.
  Every shipped binary is replaced, including one a running process holds open: an MCP client
  that started `imperium mcp-serve` from the install folder keeps the old `imperium.exe` open, so
  over an existing install the hooks first rename all three sidecars aside (`<name>.exe.stale`, or
  `.stale1` and so on) and the installer then writes the new ones. If any cannot be renamed the
  ones already moved are put back and the install aborts with a message, so the app is never left
  without its daemon. Stale copies are deleted once the files are freed, at the next install, at
  uninstall or on reboot. After the copy the hooks verify that each sidecar exists; the check is
  existence-based (the old file was moved aside before the copy, so a file there is the new
  build, not a version comparison) and warns when a running process still holds an old copy.
  **MCP clients must reconnect (restart their `imperium mcp-serve`) after an update** to get the
  new tool set.
  `scripts/ci/check-nsis-hooks.sh` (tested by `test-check-nsis-hooks.sh` in CI) fails when a
  sidecar in `build-desktop.sh` is missing from the hooks.
  On Windows the CLI is in the install folder; on Linux the deb puts it on `PATH`.
- Linux builds use Ubuntu 22.04 for an older glibc baseline.
- The deb and rpm install polkit's action for plugin approvals' presence check
  (`/usr/share/polkit-1/actions/org.imperium.plugins.approve.policy`, from
  `apps/desktop/src-tauri/linux/`); `scripts/ci/check-linux-packages.sh` fails the Linux bundle job
  if a built package lacks it or carries another copy. The AppImage cannot install it, so its
  approvals are `dialog-only`.
- MSI and RPM reject the hyphen in pre-release versions, so pre-release and experimental builds
  ship NSIS on Windows and AppImage and deb on Linux.
- Every release includes `SHA256SUMS`. An experimental release also has each OS's `SHA256SUMS-<os>`
  and `feed-<os>.json`, from which its `SHA256SUMS` and `latest.json` are built.
- `build.yml` takes `os` (`all`, or a comma-separated list of `linux`, `windows`, `macos`) and
  `macos_target` (`universal` or `arm64`); the defaults, `all` and `universal`, are what
  `release.yml` and `bundle-check.yml` build. `scripts/ci/build-matrix.sh` turns them into the
  matrix. Rust builds are cached per bundle (`Swatinem/rust-cache`, keyed by the bundle id) and
  the pnpm store by `actions/setup-node`.

## Runtime packs

Desktop bundles do not include inference runtimes. The app installs llama.cpp's own release
build for the ref pinned in `runtimes/llama-cpp.env` from
[ggml-org/llama.cpp](https://github.com/ggml-org/llama.cpp/releases), verified against the
SHA-256 digests GitHub publishes for each asset
([04](04-models-and-routing.md#runtimes)); raising `LLAMA_CPP_REF` is all a llama.cpp update
needs on the release side, once the new ref's builds are checked locally.

There is no runtime-pack pipeline of our own: an earlier `runtime-packs.yml` never built
Windows CUDA or macOS packs and was removed once the app switched to llama.cpp's own builds.

vLLM is never packaged (see [04](04-models-and-routing.md#runtimes)).

## Mobile (later)

When `apps/mobile` exists, `build.yml` gains Android (APK/AAB) and iOS (TestFlight) jobs.
Signing material is stored as repository secrets.

## Secrets

Optional; builds succeed unsigned when they are absent (without the updater key, releases have
no update feed).

| Secret                                                    | Used for                       |
| --------------------------------------------------------- | ------------------------------ |
| `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Updater signatures     |
| `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY` | macOS code signing |
| `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`             | macOS notarisation             |
| Windows signing (Azure Trusted Signing, to be decided)    | Windows code signing           |

## Repository settings

`main` is protected (applied 2026-11-07):

- Changes land through pull requests; direct pushes are rejected, including for admins.
- The `CI gate` check must pass. Branches need not be up to date with `main` before merging.
- Linear history; no force pushes or deletion; review conversations must be resolved.
- GitHub requires no approving review, because the sole maintainer cannot approve their own
  pull requests. The maintainer's explicit go-ahead is the approval, and the maintainer merges
  or authorises the merge.

`experimental` is the default branch (since 2026-11-08), so pull requests target it; every
merge into it publishes an experimental release. `main` only takes `experimental`: the
`source branch` job (part of `CI gate`) fails any pull request into `main` from another branch.
Promoting is a pull request from `experimental` into `main`, then a `vX.Y.Z` tag on `main` for a
main release.

### SearXNG live check (`searxng-live.yml`)

The spike of the managed local search instance. On `ubuntu`, `macos` and `windows`, under
Granian and under waitress, `scripts/searxng-spike.sh` installs the SearXNG commit named in
`runtimes/searxng.env` with uv and the hashed wheels-only `runtimes/searxng/requirements.lock`,
runs `runtimes/searxng/imperium_searxng.py` against a fake engine on `127.0.0.1`, and checks:
`/healthz`, a search through the fake, `/image` 404, a wrong token 401, a wrong `Host` 403, a
loopback-only listener, and `/imperium/suspensions` after the fake answers 429. The job log and
summary record install size and time and start time per cell. It never contacts a real search
engine, is informational, and is replaced by the real workflow when the install lands.

- **The pin is the commit and its archive digest.** GitHub's archive of that commit is what is
  installed, and the install refuses it unless its SHA-256 is `SEARXNG_ARCHIVE_SHA256` (if GitHub
  ever changes how it generates archives, the install fails closed until a pin bump). Changing
  `SEARXNG_COMMIT` needs a change to the lock
  in the same pull request (`scripts/ci/check-searxng-pin.sh`, in the `deny` job, like the Monty
  pin), and the `deny` job (so the merge gate) fails when the lock does not pin every requirement of
  that commit's `requirements.txt`, which it fetches at the pinned commit. The lock is compiled with `--exclude-newer`, so a fresh compile
  reproduces it.
- **Egress check, Linux only.** The Linux cells run the launcher under `strace -f` for `connect`.
  It traces `connect`, `sendto`, `sendmsg` and `sendmmsg`, and the job fails on any
  destination that is non-loopback or on port 53 (which includes lookups through the local
  `127.0.0.53` stub), and when the trace log is missing or empty. macOS and Windows have no egress check.
- **What the egress check found.** With the fake engine only, SearXNG's default
  `tracker_url_remover` plugin still fetches ClearURLs rules from `cdn.jsdelivr.net` when it
  initialises (the first start, then cached on disk), so a second start can hide it. The spike's
  settings therefore set `plugins: {}`, which replaces upstream's default plugin list, and the
  check asserts that no plugin and no engine other than the fake ones is loaded. The generated
  settings of the real install must do the same.
- **Review.** The repository has no `CODEOWNERS` file, so `runtimes/` has no automatic reviewer;
  a change there (a new pin, a new lock) needs the same review as any dependency change.
- **The real install (`install` job).** On the three operating systems it runs the ignored
  `searxng_live` test of `imperium-local`, which calls the daemon's own install code
  (`crates/imperium-local/src/searxng_env.rs`): the pinned uv (always downloaded, never one from `PATH`), the
  digest-checked source, the hashed wheels-only sync under the install environment allowlist, and a
  start under Granian, then waitress when Granian fails, that checks `/healthz` and that `/config`
  lists exactly the chosen engines and no plugin. It sends no query. It is informational until it
  has been stable for two weeks. Its unit tests (fake runner, fetch and start) run in the `rust` job.
- **The pin script.** `scripts/searxng-pin.sh pin <commit>` checks that the commit is an ancestor of
  upstream `master` and has been on it for three days (counted from the merge of its pull request,
  or from the first time the script saw a direct push, kept in `runtimes/searxng/seen.txt`;
  `--security` skips only the wait), then regenerates the archive digest, the lock, the uv digests
  and the engine lists (`engines.txt` and `engines-refused.txt`; `engines-extra.txt` and
  `engines-excluded.txt` are kept by hand), runs `pip-audit`, and writes the review section for the
  pin pull request. The `deny` job runs `scripts/ci/test-searxng-pin.sh` on recorded API answers.
- **Still to remove:** `IMPERIUM_SPIKE_NO_WORKING_DIR` from the launcher (the spike's second Granian
  run uses it), and the `pwd` stub once the pinned commit no longer imports `pwd` at module level.

### Lookup packs (`lookup-packs.yml`)

The pull-request checks build each reference lookup pack (`tools/lookup-packs`) from a tiny
fixture in the real upstream format. This job runs `scripts/ci/lookup-packs-verify.sh --real`:
it downloads every upstream artifact pinned in `packs/lookup.lock` over HTTPS (curl stops a
download larger than the pinned size), refuses one whose size or SHA-256 differs from its pin,
builds each real pack twice, requires the two `pack.db` files to be byte-identical, prints each
pack's size, row count and licence file, and checks that lookups such as `Vec::push` and
`os.path.join` find the expected entries. Each build also writes the licence text taken from the
upstream archive next to `pack.db`, and fails when the archive does not hold it.

It needs the upstream hosts (princeton.edu, static.rust-lang.org, python.org), so it does not
gate merges and its job is `continue-on-error`: it runs weekly, by hand, and on a pull request
from this repository that changes the lock file, `tools/lookup-packs/**`, the script or the
workflow. It never runs on a pull request from a fork, and its token is read-only
(`permissions: contents: read`). A scheduled failure is a prompt to look at an upstream host or
a changed artifact, not at a pull request.

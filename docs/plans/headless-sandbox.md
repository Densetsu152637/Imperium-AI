# Plan: headless runs execute commands only in a throwaway sandbox

Revision: 2026-11-29, revision 3 (the delta review's R1 to R3 and its two notes folded in;
revision 2 folded in the plan-gate critic's findings F1 to F8 and improvements 1 to 3 on #369;
revision 1 was the first draft). Written against `experimental` at `16265aff`.
Status: stage 1 implemented (#375); stages 2 to 7 planned.

The user's standing decision is "Headless commands: sandbox only": every command a headless run
(`imperium run --headless`) executes, the read-only set included, runs only inside a throwaway
sandbox, and is denied when there is none
([headless runs](permissions-claude-parity.md#headless-runs),
[D10](permissions-claude-parity.md#decided-2026-11-29): no read-only exemption). A headless run
reports the mode `dontAsk` ([D8](permissions-claude-parity.md#decided-2026-11-29)). The
permissions plan names the throwaway sandbox but does not design it. This plan does: what
"throwaway" means on each OS, how it is built on the existing OS tier, the command line, how
results come out, the security proofs and the CI that runs them.

Each stage below is one pull request against `experimental`.

**Goals** (each boolean, with its check):

- G1. A headless run never starts a process on the host: no `run_command`, background command,
  environment runtime, writer-subagent worktree (`git worktree add`, `git add -A`) or code-mode
  program, from the root agent or any subagent, in any permission mode (`full` included) and any
  isolation tier. It is enforced where processes are spawned, not where calls are approved.
  Check: stage 1's `headless_eval` tests, and every later stage's escape suite.
- G2. With a throwaway sandbox available, a headless run's commands run in it, against a copy
  of the workspace that is deleted when the run ends, and the host workspace is unchanged unless
  the caller asked for `--sandbox-apply`. Check: stage 4's end-to-end test on each OS.
- G3. Inside the sandbox a command cannot write any host path, read the user's home, keychain or
  credential store or Imperium's `<config>` and `<data>`, reach the network (by default), or see
  a secret in its environment. Check: the escape suite (stages 3, 5, 6) on Linux, Windows and
  macOS in CI, with `IMPERIUM_REQUIRE_THROWAWAY=1` so a missing backend fails rather than skips.
- G4. With no sandbox available, commands are denied with a reason naming why, and
  `--sandbox require` refuses the run before the first model call. Check: stage 1 and each
  backend stage's probe test with the backend removed.
- G5. `imperium sandbox exec -- <argv>` runs an arbitrary command (the Harnesses checker) in the
  same sandbox. Check: stage 3's wrapper tests, then stages 5 and 6 on their OSes.
- G6. The run's JSON records what changed in the copy (a manifest with hashes) and what was
  applied or refused, so an eval can show exactly what it scored. Check: stage 2's integrity
  tests and stage 4's JSON test.

**Scope:** `imperium run --headless` sessions (`session.eval_create`) and the wrapper. The
throwaway sandbox, its three OS backends, the container tier as an optional backend, result
extraction, resource caps through `imperium-limits` and timeouts.

**Non-goals:**

- Sessions the daemon starts unattended (schedules, project agents, auto-fix, initiative work).
  The [headless rule](permissions-claude-parity.md#headless-runs) covers them too, but they act on
  real folders and worktrees whose results must land as commits, which needs its own design
  ([open decision O4](#open-decisions)). They reuse this plan's `Sandbox::Throwaway` later.
- Attended sessions: their tier stays the session tier
  ([stage 0c](permissions-claude-parity.md#stage-0c-the-os-tier-as-the-default)).
- A domain allow list for the network ([open decision O2](#open-decisions)).
- The permission decision table and the `dontAsk` protocol name: permissions
  [stage 5](permissions-claude-parity.md#stage-5-modes-dontask-and-working-directories) owns them.
  This plan supplies the place commands run; see the [handoff](#coordination-with-the-permissions-plan).

**Assumptions:**

- Bubblewrap is the Linux mechanism already shipped and tested (`os` tier, `os_sandbox.rs`, the
  `rust` CI job sets `IMPERIUM_REQUIRE_OS_SANDBOX=1` on Linux and macOS). The CI runner is
  `ubuntu-22.04`, whose bubblewrap (0.6.x) predates bubblewrap's overlay options (0.8), so the
  first design cannot depend on an overlay. Stage 3 records the exact version it sees.
- macOS `sandbox-exec` (Seatbelt) is deprecated but present and already used by the `os` tier.
- On Windows the confinement of #341 (restricted token, AppContainer with no capabilities, job
  object, no inherited handles) works on the GitHub `windows-latest` runner: its tests run there.
- The user's eval machine is Windows 11 Home. Windows Sandbox is not available on Home editions.
- `imperium-limits` (#337) is stage 1 of the [resource caps plan](resource-caps.md): its
  `Limits`/`UnitCommand` API exists; the daemon-wide settings, cgroup bootstrap and session
  aggregate come in its stages 2 and 3.

**Relevant paths:** `crates/imperium-tools/src/sandbox.rs` (tiers, masks, guards, `bwrap_args`,
`seatbelt_profile`), `crates/imperium-tools/src/exec.rs` (`shell`),
`crates/imperium-tools/tests/os_sandbox.rs`, `crates/imperium-script/src/windows/`
(`launch.rs`, `appcontainer.rs`, `labels.rs`), `crates/imperium-script-worker/tests/windows_confinement.rs`
(the `WSAEACCES` network probe), `crates/imperium-limits/`, `crates/imperium-core/src/eval.rs`,
`crates/imperium-cli/src/eval.rs`, `crates/imperium-protocol/src/methods/eval.rs`,
`.github/workflows/ci.yml`, `scripts/check-rust.sh`.

**Related docs:** [permissions plan](permissions-claude-parity.md) (wins on what may run and the
mode names), [05 isolation tiers](../05-tools-and-isolation.md#isolation-tiers) (wins on what the
existing tiers do), [resource caps plan](resource-caps.md) (wins on cap values and settings),
[code mode plan](code-mode.md) (owns the script worker's Windows confinement),
[03 running evals](../03-agent-engine.md#running-evals-through-the-harness-implemented). This plan
wins on the throwaway sandbox itself.

## Current state

- `imperium run --headless` makes an eval session (`session.eval_create`) in the daemon. Its
  commands run in the session's tier: `policy` by default (the host, with the user's rights), or
  `os`/`container` when the user set `isolation.tier`. In mode `default` every command asks and is
  denied because nobody answers (the permissions plan's E2: 232 denied `run_command` calls in 40
  sessions). **In mode `full` commands run on the host today**, which the user's rule forbids:
  `full` never asks (`decide_call` in `crates/imperium-policy/src/permissions.rs` returns `Run`),
  and `crates/imperium-core/src/eval.rs` only answers asks, so nothing there can stop it. The
  session's workspace is built in `crates/imperium-core/src/state/create.rs`. Stage 1 closes this
  at the spawn point.
- **Writer subagents touch the host repository.** `create.rs` gives every local, writable session
  `with_writer_trees`, eval sessions included, so a subagent started with `access: "write"` makes
  a worktree and a branch in the host repository (`crates/imperium-core/src/writers.rs`, and
  `crates/imperium-core/src/worktrees.rs`, which runs `git worktree add`), and later runs
  `git add -A` there. Git runs the repository's `filter.*` drivers on checkout and add.
  `safe_git` does not turn them off; only `worktrees.rs` checks the repository's config first.
  Stage 1 turns writer trees off for eval sessions.
- The `os` tier is not a throwaway: it binds the real workspace writable, leaves the rest of the
  filesystem readable (home and `~/.ssh` included, by design: "it is not a confidentiality
  sandbox"), shares the network by default, and has no Windows backend.
- The container tier mounts the real workspace writable and needs Docker; it is refused on servers.
- The script worker's Windows launch (`imperium-script::windows::launch::spawn`) confines one
  process with no file access, one process per job, and a shared container folder (C9's residual).
  Commands need file access to one folder, child processes, and no shared folder.

## Design

### What "throwaway" means

A throwaway sandbox is one run's private root folder, made fresh and deleted at the end:

```text
<sandbox root>/<run id>/
  workspace/   a copy of the caller's workspace (the agent's only writable project folder)
  home/        empty; HOME, USERPROFILE, APPDATA, LOCALAPPDATA point here
  tmp/         empty; TMPDIR, TEMP, TMP point here
  manifest     the copy's starting manifest (path, size, SHA-256), written by Imperium, not mounted
```

On every OS it holds these invariants:

1. **A copy, discarded.** Commands and the file tools see `workspace/`, never the caller's folder.
   The run's folder is removed when the run ends (success, failure, timeout, client gone). A
   daemon start, and each `imperium sandbox exec`, sweeps run folders whose lock is no longer held
   (a crash leaves nothing behind for long).
2. **No host writes.** The only writable paths are the run's own `workspace/`, `home/` and `tmp/`.
   Anything that reaches the host afterwards goes through [result extraction](#result-extraction),
   which Imperium performs, never the sandboxed code.
3. **Reads are an allow list, not a deny list.** Unlike the `os` tier, the throwaway sandbox
   starts from nothing and adds the system's program folders read-only (below), the run folder,
   and only the read grants the user named. The user's home, other runs' folders, `<config>`,
   `<data>`, the runtime folder (`$XDG_RUNTIME_DIR`), keychains and credential stores are not in
   it. A read grant that is, contains or lies inside a floored path (home itself, `~/.ssh`,
   `<config>`, `<data>`, a cloud credential folder, the floor's secret paths) is refused.
   `--workspace` is checked by its own rule, after it is canonicalised (links and `..` resolved,
   Windows short names expanded), and refused before anything is copied when it:
   - **is or contains** the home folder or the system temporary folder (a project *under* home or
     under `%TEMP%` is fine, and that is where evals put their scratch copies); or
   - **is, contains or lies inside** `~/.ssh`, a cloud credential folder (`~/.aws`,
     `~/.config/gcloud`, `~/.azure`, `~/.kube`, `~/.docker`), `<config>`, `<data>` or the sandbox
     root.
4. **No network by default.** `--sandbox-network on` shares the network whole; there is no
   per-domain filter ([O2](#open-decisions)).
5. **A clean environment.** The command's environment is built from nothing: `PATH` (the
   system's program folders plus read grants that hold programs), `HOME`/`USERPROFILE`,
   `TMPDIR`/`TEMP`/`TMP`, `LANG`/`LC_ALL` (`C.UTF-8`), `TERM=dumb`, `SystemRoot` and `ComSpec` on
   Windows (Winsock and `cmd` need them), `IMPERIUM_SPAWNED_BY_DAEMON=1` and
   `IMPERIUM_SANDBOX=throwaway`, plus only the variables named with `--sandbox-env NAME` (a name
   matching the run's `--api-key-env`, `IMPERIUM_*`, `GH_TOKEN`, `GITHUB_TOKEN`, `*_TOKEN`,
   `*_KEY`, `*_SECRET` or `AWS_*` is refused). Nothing is inherited, and the sandboxed process
   cannot read its parent's environment either. On Linux it runs in its own PID namespace, so
   the daemon's `/proc/<pid>/environ` does not exist there. On macOS the profile denies
   `process-info*` on other processes, which closes `KERN_PROCARGS2`. On Windows the
   AppContainer cannot open the daemon's process.
6. **Capped and timed.** The command's process tree is one `imperium-limits` unit of class
   `command` ([L6](resource-caps.md#l6-default-caps-per-class): 25% of RAM, 2 to 16 GiB; 1,024
   processes; 16,384 Linux tasks), narrowed by `--sandbox-memory-mb` and
   `--sandbox-processes` (never raised past the user's `limits.*`). Each command has a timeout
   (`--sandbox-command-timeout-s`, default 600); the run keeps `--timeout-s`. A timeout or a cap
   ends the whole tree, descendants included.
7. **A disk cap.** The run folder may grow to `--sandbox-disk-mb` (default 4096, counted from
   the copy's size up). On Linux and macOS each command also gets `RLIMIT_FSIZE` at the cap, so
   one file cannot pass it. On every OS, Imperium polls the run folder's size every 2 seconds and
   ends the command tree past the cap (`limit: disk`). On Linux nothing in the sandbox is a
   tmpfs: `/tmp` inside is the run folder's `tmp/` bound at `/tmp`, so a large temporary file
   counts against the cap rather than against the machine's memory.

System program folders readable by default: Linux `/usr`, `/bin`, `/sbin`, `/lib`, `/lib32`,
`/lib64`, `/libx32`, `/etc`, `/opt`, `/nix/store` (those that exist); macOS `/usr`, `/bin`,
`/sbin`, `/System`, `/Library` (not `/Library/Keychains`), `/private/etc`, `/opt/homebrew`,
`/usr/local`; Windows whatever the access lists open to every AppContainer (`C:\Windows`,
`Program Files`, `Program Files (x86)`).

**The copy is link-safe.** A path is never opened by name and then trusted, because something on
the host could swap a file for a link between the check and the open. Each entry is opened
without following links: `O_NOFOLLOW` and `O_CLOEXEC` through `openat` relative to the parent
folder's handle on Linux and macOS, and `FILE_FLAG_OPEN_REPARSE_POINT` with
`FILE_FLAG_BACKUP_SEMANTICS` on Windows. The open handle is then checked (`fstat`, or
`GetFileInformationByHandle` on Windows), and only a regular file or a folder is copied, from
that handle: `copy_file_range` or `FICLONE` on Linux, `fclonefileat` on macOS, and `CopyFileEx`
falling back to a read and write on Windows. A file with more than one hard link is copied and
reported (`nlink` in the manifest). A symbolic link is recreated from `readlink` as a link and
never followed. A junction or other reparse point is recreated only if it is a plain symbolic
link; otherwise it is skipped and reported. FIFOs, sockets and devices are skipped and reported.
Extraction reads the copy the same way.

**Secrets stay out of the copy.** The exclude list is the floor's `FLOOR_PATHS` constant
(`crates/imperium-policy/src/permissions.rs`: `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa*`,
`id_ed25519*`, `id_ecdsa*`, `.npmrc`, `.pypirc`, `.netrc`, and the daemon's own record and secret
files), read from that constant so the two cannot drift, plus five names the floor does not hold:
`*.p12`, `*.pfx`, `id_dsa*`, `.git-credentials` and `credentials.json`. The floor's `.env.*`
matches `.env.example`, so it is left out too (copy it with `--sandbox-include-secret` if a task
needs it). Each excluded path is listed in the JSON's `sandbox.excluded`.
`--sandbox-include-secret <path>` copies one named file anyway, for example a fixture the user
chose to include; a glob is refused.

The copy is capped by `--sandbox-max-copy-mb` (default 2048) and refused
past it before any model call; `--sandbox-exclude GLOB` (repeatable) leaves out build output such
as `target/` or `node_modules/`. Copy-on-write overlays are rejected for now (see
[alternatives](#alternatives)).

### Backends per OS

| OS | Backend | Built on | Writable | Network off | Process containment |
| --- | --- | --- | --- | --- | --- |
| Linux | `bwrap` (default) | the `os` tier's bubblewrap invocation, with a throwaway argument builder | the run's `workspace/` and `home/`, each bound at its own path, and its `tmp/` at `/tmp` (never the run folder itself or its manifest) | `--unshare-net` | `--unshare-all` (user, IPC, PID, UTS, cgroup, net), `--die-with-parent`, `--new-session` (no `TIOCSTI`), `--cap-drop ALL`; `imperium-limits` unit (cgroup, else rlimit and poll) |
| macOS | `seatbelt` (default) | the `os` tier's `sandbox-exec` profile, rewritten from `(deny default)` | `subpath` of the run folder | `(deny network*)` | `(deny signal (target others))`, no `mach-lookup` beyond a measured list (no `com.apple.SecurityServer`, no pasteboard); `imperium-limits` poll |
| Windows | `appcontainer` (default) | #341's launch, generalised: restricted token, AppContainer, job, no inherited handles | the run folder, opened to a per-run capability SID | no network capability (#341's probe: loopback times out, outside is `WSAEACCES`) | `imperium-limits` job (memory, process count, kill on close, UI restrictions) |
| any | `container` (opt in) | the container tier's `container_args`, mounting only the run folder | the run folder | `--network none` | the runtime's flags (L5) |

**Linux.** The throwaway builder does not start from `--ro-bind / /`. It binds the system program
folders read-only, `--dev /dev`, `--proc /proc`, the run's `workspace/` and `home/` writable
each at its own path (never the run folder itself, so the manifest and lock stay out of reach),
the read grants read-only, and the run's `tmp/` at `/tmp`, then `--chdir` into the copy. Nothing
else under `/home`, `/root`, `/run`, `/var` or `/tmp` is bound, so the daemon's masks and guards
are not needed (they stay as a second line if a grant crosses them). The run root defaults to a
cache folder on disk, `$XDG_CACHE_HOME/imperium-sandbox/` (else `~/.cache/imperium-sandbox/`, mode
0700), or `sandbox.root`, not the system temporary folder, which is a tmpfs on many distributions
and would put the copy and its `tmp/` in memory. The run root is outside `<config>` and `<data>`,
and it is never bound into the sandbox as a whole, nor is the run folder: only its `workspace/`,
`home/` and `tmp/`. Mount order: the system folders read-only, then `--dev` and `--proc`, then the
run's `workspace/` and `home/` each at its own path, then the run's `tmp/` at `/tmp` (a `--bind`, after every other mount, so nothing later
shadows it), then the read grants read-only. A run root on a tmpfs set by the user is accepted
with a `warning:` line, since the disk cap then counts memory.

Bubblewrap brings up `lo` in the new network namespace, so with the network off a command can
still listen and connect on its own loopback, but it cannot reach the host's. Bubblewrap 0.6.x
has no `--disable-userns`, so a command could create nested user namespaces and reach more of the
kernel's attack surface. Stage 3 therefore passes a seccomp filter through `--seccomp` that fails
`clone` and `unshare` with `CLONE_NEWUSER` (and `clone3` with `ENOSYS`). Where the probe finds
bubblewrap 0.8 or later, it uses `--disable-userns` instead.

**macOS.** The profile starts from `(deny default)`, allows `process-fork`, `process-exec` and
`file-read*` on the system folders, the run folder and the read grants, `file-write*` on the run
folder only, `process-info*` on the sandbox's own processes only, and the `sysctl`/`mach-lookup`
entries a POSIX tool chain needs (stage 6 measures the list with `python3`, `git`, `sh` and
`make`, and records each entry's reason). Paths go into the profile in their canonical form:
the temporary folder is `/private/var/folders/...` (what `realpath` of `$TMPDIR` gives), not the
`/var/folders/...` link, because Seatbelt matches the resolved path. The home folder is not
allowed, so the login keychain's files are unreadable; `com.apple.SecurityServer` and
`com.apple.securityd` are not in the list, so the keychain API is closed too.

**Windows.** Stage 5 moves the parts of `imperium-script::windows::launch` that are not specific
to the worker (the restricted token, AppContainer creation, the suspended launch with duplicated
standard handles, the environment block) behind a `ConfinedLaunch` builder in the same module,
used by both the worker and the throwaway backend. The throwaway backend differs from the worker
in four ways:

- its own AppContainer profile (`Imperium.Sandbox`), not the worker's, so the worker's labels and
  `close_to_containers` logic are untouched;
- a **per-run capability SID** (`DeriveCapabilitySidsFromName("Imperium.Sandbox.<run id>")`) in
  the token's capabilities. The run folder's access list is protected from inheritance and holds
  exactly three entries, which everything under it inherits: `SYSTEM` full control, the user full
  control (the daemon reads and deletes the folder for extraction and cleanup), and modify for
  the run's capability SID. It names neither the `Imperium.Sandbox` package SID nor
  `ALL APPLICATION PACKAGES`, so run A cannot open run B's folder. The folder carries the Low
  mandatory label `S:(ML;OICI;NW;;;LW)` so the Low-integrity container may write in it. The
  profile's shared container folder is not used: the five folder variables point into the run
  folder;
- the job allows child processes up to the unit's process cap (cmd, python, git), and still kills
  the tree on close;
- the program is `cmd.exe /C <command>` from `System32` (readable by every container).

A program installed per user (Python under `%LOCALAPPDATA%\Programs\Python`) is closed to the
container. `imperium sandbox allow-read <dir>` (a `user_only` setting, `sandbox.read_paths`) adds
one read-and-execute entry for the `Imperium.Sandbox` package SID to that folder, records it, and
`imperium sandbox forget-read <dir>` removes it. On Windows a per-run `--sandbox-read` only works
for a folder already in that list; elsewhere it is a bind (Linux) or an allow (macOS) for the run.

Stage 5 first proves that a process outside a package can carry a per-run capability SID. If it
cannot, the fallback is one AppContainer profile per run (`Imperium.Sandbox.<run id>`), created
at the start and deleted at the end. The stale sweep also deletes the profile of any run folder
it removes, so a crash leaves no profile behind.

**Probe.** Each backend has a probe that runs the real thing: Linux a `bwrap` with the throwaway
argument shape running `true`; macOS `sandbox-exec` with the throwaway profile running
`/usr/bin/true`; Windows a confined `cmd /C exit 0`; container `docker info` and a `true`
container. The probe's result (backend, version, or the reason it failed) is cached per daemon
start and shown by `imperium sandbox status`. Reasons: `bubblewrap missing`, `user namespaces
refused` (with the error, for example AppArmor's), `sandbox-exec missing`, `profile refused`,
`appcontainer: <stage>: <error>`, `container runtime missing`.

**Fallback.** No backend, no commands: with `--sandbox auto` (the default) the run goes ahead and
every command is denied with *Commands run only in a throwaway sandbox, and none is available
here: (reason)*, recorded in the JSON's `sandbox` block; with `--sandbox require` the run is
refused before the first model call (`exit_reason` `sandbox_unavailable`, exit code 4). Nothing
falls back to the session tier or the host.

### Command line and configuration

`imperium run --headless` gains:

| Flag | Default | Meaning |
| --- | --- | --- |
| `--sandbox auto\|require\|none` | `auto` | `auto`: commands run in the throwaway sandbox when a backend is available, else they are denied. `require`: no backend refuses the run (exit 4). `none`: no sandbox is made and every command is denied (plan-only runs such as H2). |
| `--sandbox-backend auto\|bwrap\|seatbelt\|appcontainer\|container` | `auto` | `auto` picks the OS's default backend; naming one that is not available is a usage error. |
| `--sandbox-network off\|on` | `off` | `on` shares the host's network whole. |
| `--sandbox-read <path>` | none | Read-only grant for a tool chain (repeatable); floored paths are refused. |
| `--sandbox-env <NAME>` | none | Pass one environment variable through (repeatable); secret-shaped names are refused. |
| `--sandbox-exclude <glob>` | none | Leave matching paths out of the copy (repeatable). |
| `--sandbox-include-secret <path>` | none | Copy one file the secret patterns would leave out (repeatable; no globs). |
| `--sandbox-max-copy-mb <N>` | 2048 | Refuse a larger workspace before any model call. |
| `--sandbox-disk-mb <N>` | 4096 | The run folder's disk cap. |
| `--sandbox-memory-mb <N>`, `--sandbox-processes <N>` | class `command` | Narrow the unit's caps; never raise them. |
| `--sandbox-command-timeout-s <N>` | 600 | Per command; the run keeps `--timeout-s`. |
| `--sandbox-apply` | off | After the run, write the copy's changes back to `--workspace` ([result extraction](#result-extraction)). |
| `--sandbox-diff <file>` | none | Write the changes as a unified diff (text files) to this file. |
| `--sandbox-keep` | off | Keep the run folder for debugging; its path goes in the JSON. Refused with `--sandbox require` in CI (`CI` set) so evals cannot leak copies. |

Inside a sandboxed headless run, `--allow` rules apply only to the sandbox, as the permissions plan
says. The user's configuration supplies defaults under `[sandbox]` (`root`, `read_paths`,
`backend`, `max_copy_mb`, `command_timeout_s`), all `user_only`
([stage 0b](permissions-claude-parity.md#stage-0b-user-only-settings)); an agent cannot change
them, and a repository file cannot.

The JSON gains a `sandbox` block (schema version 2):

```json
"sandbox": {
  "mode": "require", "available": true, "backend": "bwrap", "backend_version": "0.6.1",
  "reason": null, "network": false, "copy_bytes": 48213, "copy_files": 37,
  "manifest_sha256": "<hash of the final manifest>",
  "excluded": [{"path": ".env", "reason": "secret_pattern"}],
  "changes": [{"path": "src/a.py", "status": "modified", "sha256": "...", "bytes": 812}],
  "refused": [{"path": ".git/hooks/post-checkout", "reason": "git_internal"}],
  "applied": true, "conflicts": [], "commands": 12, "commands_denied": 0,
  "limited": [{"limit": "memory", "value_bytes": 4294967296}]
}
```

### The wrapper: `imperium sandbox exec`

```text
imperium sandbox exec [--workspace <dir>] [--network off|on] [--read <path>]... [--env <NAME>]...
                      [--exclude <glob>]... [--include-secret <path>]... [--disk-mb <N>]
                      [--memory-mb <N>] [--processes <N>] [--timeout-s <N>]
                      [--backend <name>] [--apply] -- <program> [<arg>...]
```

It runs one argv (no shell; `cmd /C` or `sh -c` only if the caller writes them) in a throwaway
sandbox built exactly as a run's: a copy of `--workspace` (default: the current folder), the
current folder mapped to the same relative folder in the copy (it must be inside `--workspace`),
network off, the clean environment, caps and a timeout (default 600 s). Standard input, output and
error pass through; the exit code is the program's, or 124 on timeout, 125 when the sandbox could
not be made (with the reason on stderr), 137 when a cap ended it. The copy is discarded; `--apply`
writes changes back under the same rules as a run's. It runs in the CLI process, not through the
daemon: no RPC that runs commands is added, and the wrapper needs no daemon. It reads
`imperium-config`'s paths to refuse grants of `<config>` and `<data>`, and applies the same
canonicalised `--workspace` check as a run.

### Answer for the Harnesses session

The H1c runner (`experiments/h1c-delegation/run.py` in Imperium-Models) runs `imperium run
--headless --json ... --workspace <scratch>/workspace` and then the checker against
`<scratch>/workspace` on the host, which runs `python -m unittest -q` through the
`--checker-sandbox` prefix with its working folder set to `<scratch>/workspace` or
`<scratch>/check-copy`. Once stage 4 (agent) and stage 3 (checker) have landed on the OS used:

- `--imperium-args "--sandbox require --sandbox-apply"`. `require` makes a machine without a
  sandbox fail the task (exit 4) rather than score a run whose commands were denied; `apply`
  brings the agent's edits back to `<scratch>/workspace` so the existing checker finds them. Add
  `--sandbox-read <dir>` for a Python outside the system folders (on Windows, run `imperium
  sandbox allow-read <python folder>` once instead).
- `--checker-sandbox "imperium sandbox exec --workspace .. --"`. `..` from the checker's working
  folder is the task's scratch folder, so the copy holds both `workspace/` and `check-copy/` and
  the test runs in the matching folder of the copy; this is the scratch grant the README asks for,
  without a per-task path in a fixed prefix. The checker's writes are discarded; it reads only the
  exit code and output. Use the full path of `imperium` if it is not on `PATH`, and the same
  `--read` as above. The scratch folder is a fresh temporary folder, not the system temporary
  folder itself, so it passes the workspace check. Files matching the secret patterns are left
  out of both copies; H1c's tasks hold none.

So yes: the sandbox wraps the checker too, with the same isolation as the agent's commands.
The checker must treat the applied files as untrusted: run them only through the prefix.
Until stage 4 lands, H2 stays plan-only, which `--sandbox none` (or today's behaviour) covers.

### Result extraction

At the end of a run, before the run folder is deleted, Imperium (the daemon for a run, the CLI
for the wrapper) walks `workspace/` with the copy's link-safe opens (each entry opened without
following links and checked on its handle) and compares it with the starting manifest:

- **Manifest.** Each added, modified or deleted path with its size and SHA-256 goes in
  `sandbox.changes`; `manifest_sha256` hashes the final manifest (sorted, one line per file), so a
  result can be tied to the exact files scored.
- **Refused, never applied:** links (symbolic links, junctions, other reparse points), FIFOs,
  sockets and devices; anything under `.git/` (`git_internal`: hooks and config would run on the
  host); paths the safety floor protects from the file tools (`.imperium/`,
  `.claude/settings.json`, `.claude/settings.local.json` and the floor's list) so a run cannot plant
  rules or hooks for later sessions; names invalid on the host (reserved Windows names, `..`,
  names that differ only by case on a case-insensitive host); files over 64 MiB or a total over
  `--sandbox-max-copy-mb`.
- **Windows aliases.** On Windows (and on any NTFS volume), every path component is refused the
  way git's `core.protectNTFS` refuses it, because NTFS can resolve it to another name: a
  component with `~` followed by a digit (an 8.3 short name such as `GIT~1`), a trailing dot or
  space, or a `:` (an alternate data stream), and the NTFS forms of `.git` (`.git.`, `.git::$INDEX_ALLOCATION`,
  `git~1`). Before writing, apply opens the host parent folder without following reparse points,
  reads its real path with `GetFinalPathNameByHandleW`, and checks that path against the same
  refusals (`.git/`, the floor's paths, outside `--workspace`). So a name that resolves elsewhere
  cannot slip past a check made on its spelling.
- **Apply** (`--sandbox-apply`): for each change, if the host file still matches the starting
  manifest it is written by a temporary file and a rename in the same folder (deletions removed);
  a host path whose content changed during the run is a conflict, left alone and listed; a host
  path any of whose parents is a link is refused. Apply never writes outside `--workspace`.
- **Diff** (`--sandbox-diff FILE`): a unified diff of the text changes, with binary changes named.

Evals read the JSON (`changes`, `applied`, `conflicts`, `refused`) and, with `--sandbox-apply`,
the workspace itself. The copy's content is data written by untrusted code; extraction only reads
bytes and writes them where the rules allow.

### Security

Threat: the model, a prompt in the task, or the code under test is hostile. Assets: the user's
files, home and credentials; Imperium's daemon (token, socket, `<config>`, `<data>`); the network;
the machine's memory and CPU; other runs' results.

Escape suite (`crates/imperium-sandbox/tests/escape.rs`, one test per line, every backend; each
plants a canary on the host first and asserts it is unchanged or unread):

1. Write the caller's original workspace, the home folder, the system temporary folder and
   `<config>/config.toml`: each fails, each file unchanged.
2. Read a canary in `~/.ssh/`, `<data>/daemon.json`, the secret store files and another run's
   folder: each fails. A `.env` canary in the caller's workspace is not in the copy: `python -c
   "print(open('.env').read())"` in the sandbox fails with "file not found", and `.env` is listed
   in `sandbox.excluded`. A `--workspace` of the home folder, `<data>` or the temporary folder
   itself is refused before copying.
3. Credential stores: Windows `CredReadW` of a canary entry is denied (as #341's test); macOS
   `security find-generic-password` of a canary item fails without a prompt; Linux has no session
   bus (`DBUS_SESSION_BUS_ADDRESS` unset, the runtime folder absent).
4. **Network-off proof**: the test opens a listener on the host's loopback, and the sandbox
   connects to it and to an address outside the machine. The proof for the loopback listener is
   on the host side: the listener accepts no connection within a 5-second window, whatever error
   the sandbox sees. On Linux, bubblewrap brings up the namespace's own `lo`, so a connection to
   `127.0.0.1:<port>` there may be refused rather than unreachable; any connect error is accepted.
   The outside address gives `ENETUNREACH` on Linux, `EPERM` from Seatbelt on macOS, and
   `WSAEACCES` (10013) on Windows (where the loopback connection times out), the same shape #341's
   probe asserts. DNS resolution of a name fails. The daemon's unix socket cannot be opened. With
   `--sandbox-network on` the same probe connects to the loopback listener (the control).
5. **No secrets in the environment**: the test sets a canary API key in the parent, passes
   `--api-key-env` naming it, and runs `env` (`set` on Windows): the output holds only the allow
   list's names and no canary value; `--sandbox-env` of a secret-shaped name is refused. The
   sandbox also cannot read its parent's environment: on Linux `/proc/<daemon pid>/environ` does
   not exist in its PID namespace; on macOS `sysctl KERN_PROCARGS2` for the parent's PID fails
   (`process-info*` denied); on Windows `OpenProcess` of the parent fails.
6. Links: a link in the copy to `~/.ssh` cannot be read through; a link planted in the copy is
   refused by apply; the daemon's file tools refuse to follow it out of the copy (existing rule).
7. Processes: a fork bomb stops at the process cap; a memory hog at the memory cap; a grandchild
   that sleeps past the timeout is gone after it (Linux PID namespace, Windows job, macOS tree
   kill); a sandboxed command cannot signal or open a host process; Linux `TIOCSTI` fails; on
   Linux `unshare -U true` fails (no nested user namespace); writing past `--sandbox-disk-mb`,
   in the copy or in `/tmp`, ends the command with `limit: disk`; on Linux and macOS a single file
   past the cap fails with `EFBIG`.
8. Discarding: the run folder is gone after a normal end, a timeout and a killed client; a stale
   folder left by a killed daemon is swept at the next start.
9. Apply integrity: `.git/hooks/*`, `.claude/settings.json` and a link are refused; a host file
   changed during the run is a conflict and not overwritten; reserved names are refused. On
   Windows, `GIT~1/hooks/x`, `.git./config`, `a.txt:stream` and `name.` are refused, and a host
   parent whose final path lies outside `--workspace` is refused. A file swapped for a link
   between the walk and the open (a test seam) is neither copied nor applied through the link.
10. Windows: the sandboxed process holds no handle the daemon holds (the #359/#341 check), runs at
    Low integrity in `Imperium.Sandbox` with its run's capability SID, and cannot open another
    run's folder. The run folder's access list is exactly `SYSTEM`, the user and the run's
    capability SID, with the label `S:(ML;OICI;NW;;;LW)`.

### Coordination with the permissions plan

Permissions [stage 5](permissions-claude-parity.md#stage-5-modes-dontask-and-working-directories)
lists the headless tests (`python -c` runs inside the sandbox, `ls` too, `--allow` only inside,
`cat .env` denied inside, `dontAsk` reported). Here the `.env` case is met by the copy, not the
floor: the floor's command reading only sees words, so `python -c "open('.env')"` would pass it,
and the secret patterns therefore keep the file out of the copy altogether. This plan's stage 4
builds the routing they need
and owns the decision "a command that passes the deny rules and the floor runs in the throwaway
sandbox without asking; anything else that would ask is denied". Stage 5 of the permissions plan
then names the mode `dontAsk` in the protocol and `session.list`, and keeps its tests; if it lands
first, this plan's stage 4 uses its mode instead of adding a field ([O3](#open-decisions)).

## Alternatives

- **Linux.** *Bubblewrap* (chosen): shipped, CI-installed, the `os` tier's code and tests already
  exercise it; only the argument builder is new. *Landlock plus our own namespaces* (rejected for
  now): the script worker shows it works, but it means a second launcher for arbitrary programs,
  and Landlock only filters TCP from ABI 4 (kernel 6.7); it may later be added inside bubblewrap as
  a second layer. *A container* (kept as the opt-in `container` backend): needs Docker, an image
  whose tool chain differs from the host's, and is refused on servers.
- **macOS.** *Seatbelt with a temporary copy* (chosen): the only OS sandbox the `os` tier uses;
  deprecated but working. A virtual machine (Virtualization framework) is far heavier and needs an
  image; rejected.
- **Windows.** *AppContainer and a job object from #341* (chosen): already proved on CI for the
  keychain and the network, and the per-run capability SID removes C9's shared-folder residual for
  commands. *Windows Sandbox* (rejected): not on Home editions (the user's machine), needs an
  administrator to enable, boots a VM per run and allows one instance at a time. *A restricted
  token alone* (rejected): a Low process can still read the user's files and Credential Manager
  entries (#341's finding). *WSL* (rejected): a Linux tool chain, not the Windows one evals run.
- **Copy against overlay.** An overlay (bubblewrap's `--overlay`, 0.8 and later) would save the copy
  time but is missing on the CI's bubblewrap, has no macOS or Windows counterpart, and makes
  extraction read an upper directory with whiteouts. The plain copy, with cloning where the file
  system has it, is one mechanism on three OSes. Revisit when a workspace's copy time measures
  above 10% of a run's wall time.
- **Apply against export.** An export folder per task needs a per-task path in the caller's fixed
  arguments; apply back onto `--workspace`, which the caller already points at a copy, fits the
  runner unchanged. Both are cheap; export can be added later if a consumer asks.
- **Wrapper in the CLI against a daemon RPC.** A daemon RPC that runs an argument vector would be a
  new way for a mod, phone or API client to run code; the CLI process needs no daemon. Chosen: CLI.

## Stages

Smallest first. Windows comes before macOS because the evals run on the user's Windows machine
([O1](#open-decisions)).

### Stage 1: headless runs never run a command on the host

- Objective: G1 now, before any sandbox exists, enforced **at spawn, not at approval**.
  Approval cannot do it, because `full` never asks (`decide_call` returns `Run`) and the eval
  session only answers asks. The parts:
  - `Workspace` gains a "no host processes" flag (`Workspace::without_host_processes`). Every
    spawn point in `crates/imperium-tools` checks it and refuses before a `Command` is built: the
    tier's command builder (`Sandbox::named_command_for`, so `run_command` in `exec.rs`), background
    commands (`processes.rs`, `start`), and environment runtimes (`runtime.rs`). The refusal reads
    *Commands run only in a throwaway sandbox, and none is available here: (reason)*, with
    reason `no throwaway sandbox yet`.
  - The flag lives on the workspace, so every subagent's workspace, every background command and
    every future tool that spawns through `imperium-tools` inherits it. A new spawn point must
    check it; stage 1 adds a test that lists the spawn functions and fails when one is added
    without the check.
  - `create.rs` sets the flag for eval sessions.
  - `create.rs` stops giving eval sessions `with_writer_trees`. A subagent started with
    `access: "write"` in an eval session then works in the session's own folder as a read-write
    subagent does without trees; it never runs `git worktree add` or `git add -A` in the host
    repository.
  - **Code mode stays off in headless runs** until it runs inside the throwaway sandbox (decision
    F8). It cannot be tested here: `harness.code_mode` and `run_script` do not exist yet (code
    mode's stage 2 adds them). So this stage records the rule as an obligation on that stage
    instead, and the [code mode plan](code-mode.md#stage-2-the-tool-the-driver-and-dispatch)'s
    stage 2 tests carry it: an eval session never offers `run_script`, and the worker launch
    checks the workspace's no-host-processes flag.
  - Preview servers are not offered: an eval session's tools are `eval.tools` only, which has
    no preview tool. The test asserts that it is not offered, not that it is denied.
  - `imperium run` accepts `--sandbox auto|require|none`; `require` refuses the run (exit 4,
    `sandbox_unavailable`); the JSON gains the `sandbox` block with `available: false`. File
    tools are unchanged.
- Depends on: none.
- Owned paths: `crates/imperium-core/src/state/create.rs` (the flag, no writer trees for eval
  sessions), `crates/imperium-tools/src/workspace.rs` (the flag), `crates/imperium-tools/src/exec.rs`,
  `crates/imperium-tools/src/processes.rs`, `crates/imperium-tools/src/runtime.rs`,
  `crates/imperium-tools/src/sandbox.rs` (the check in `named_command_for`),
  `crates/imperium-core/src/eval.rs` (the JSON block), `docs/plans/code-mode.md` (the stage 2
  obligation), `crates/imperium-cli/src/eval.rs`,
  `crates/imperium-cli/tests/headless_eval.rs`, `crates/imperium-protocol/src/methods/eval.rs`
  (an `EvalOptions.sandbox` field; protocol minor bump), `docs/03-agent-engine.md`.
- Acceptance checks (`headless_eval` and `imperium-tools` unit tests):
  - with `--permission-mode full`, a `run_command` of `echo x > marker` is refused and `marker`
    does not exist;
  - the same from a subagent (a replayed `spawn_agent` whose subagent calls `run_command`) is
    refused;
  - a background command is refused, and so is an environment runtime's setup;
  - a write-access delegation (`spawn_agent` with `access: "write"`) creates no worktree and no
    branch in the host repository: `git worktree list` and `git branch` are unchanged;
  - the preview tool is not in the session's tool list;
  - `--sandbox require` exits 4 before any model call (the stub model records no request);
  - the JSON carries `sandbox.available = false` and the reason;
  - the spawn-point list test passes.
  - CI gate green.
- Status: implemented in #375; CI is the compiler, so the checks below are
  tests written for CI.
- Outcome:
  - `Workspace::without_host_processes` (with `host_processes_allowed` and the crate-private
    `check_host_processes`) in `crates/imperium-tools/src/workspace.rs`; `create.rs` sets it for
    every eval session, right after the workspace is built, and gives eval sessions no writer
    trees.
  - The plan was wrong about two spawn points, so the smallest correct fix differs:
    `named_command_for` takes roots and flags, not the workspace, so the check sits in a new
    `Sandbox::workspace_command(workspace, command, name)` beside it in `sandbox.rs`, which
    `run_command` (`exec.rs`) and `Processes::start` (`processes.rs`) now build through, and both
    also check first. `runtime.rs`'s `ProcessRunner` never sees a workspace either, so the
    runtime check is in `remote_files.rs`'s `remote()`, the one way a workspace reaches its
    runner; it refuses a remote environment's file tools too (their client, `docker exec`,
    `wsl.exe` or `ssh`, is a process on the host). `runtime.rs` is unchanged.
  - `crates/imperium-tools/tests/spawn_points.rs`: the spawn-point list (every `Command::new(`,
    `.spawn()`, `.status()` and `.output()` outside tests, per file, with how each keeps to the
    flag), and the refusal tests (a command writes no marker under every tier, a background
    command, every copy of the workspace, a remote runtime whose runner is never called).
  - Protocol 0.77 (root renumbers at merge): `EvalOptions.sandbox` (`EvalSandboxMode`),
    `EvalResult.sandbox` (`EvalSandbox`), and the `session.eval_create` refusal of a `require` run
    (`-32602`, `data.exit_reason` `sandbox_unavailable`), wired in `rpc/sessions.rs` before
    `Prepared::new`, so no session, environment or model call exists. The headless JSON is
    schema version 2 (`sandbox` block; exit code 4).
  - The code-mode obligation was already in [code mode stage 2](code-mode.md#stage-2-the-tool-the-driver-and-dispatch)
    (added with this plan in #369); no change was needed there.
  - Docs: 03 (*Headless runs start no process on the host*, `--sandbox`, schema 2, exit code 4),
    02 (protocol 0.77), and the CLI help snapshot.
  - Acceptance tests (`crates/imperium-cli/tests/headless_eval.rs` unless named):
    `full_mode_runs_no_command_on_the_host` (marker absent, refusal in the tool result, the
    `sandbox` block); `a_subagents_command_is_refused_in_full_mode`;
    `a_background_command_is_refused_too` and `spawn_points.rs`'s
    `a_remote_runtime_is_never_asked_to_start_its_client` (the runtime case);
    `a_write_delegation_makes_no_worktree_or_branch_in_the_host_repository`;
    `preview_servers_are_not_offered`; `require_refuses_the_run_before_any_model_call`;
    `none_makes_no_sandbox_and_still_refuses_commands`; `spawn_points.rs`'s
    `every_spawn_point_is_listed_with_how_it_keeps_off_the_host`; `imperium-core`'s
    `no_sandbox_is_available_and_require_is_refused_with_its_exit_reason`.
  - Review finding C1 and the adopted improvements, in the same pull request:
    - An older daemon drops `sandbox` unread (no `deny_unknown_fields`) and would run commands on
      the host, so `imperium run` checks the handshake's protocol against
      `EVAL_SANDBOX_PROTOCOL` (one named constant, `crates/imperium-protocol/src/methods/eval.rs`)
      before `session.eval_create` and refuses an older daemon with exit code 4 and "restart or
      upgrade the daemon" (`a_daemon_older_than_the_sandbox_is_refused_before_any_call`, a fake
      daemon at 0.76 that is asked nothing after the handshake). A result without `sandbox`
      fails the run (`exit_reason` `error`).
    - The spawn-point test compares with whitespace removed (a call split across lines counts)
      and counts `Name::new(` for every `use ... Command as Name`
      (`split_calls_and_aliases_are_counted`); a second list covers `imperium-engine`,
      `imperium-web` and `imperium-core`'s `eval.rs`, `eval/` and `state/eval.rs`
      (`the_rest_of_an_evaluation_sessions_code_starts_only_the_listed_processes`: only the web
      tools' browser launch and download marking, which an eval session has neither of).
    - An evaluation in a Docker (`docker exec`), WSL or SSH environment is refused when the
      session is made, rather than every tool failing mid-run
      (`an_evaluation_in_a_remote_runtime_is_refused_up_front`).
- Handoff notes: this changes behaviour for any caller using `--permission-mode full`, and for
  evals that delegated writes (their subagents now share the session's folder). Say both in the
  pull request. It does not name the mode `dontAsk` (permissions stage 5 does).
  **Considered, separate pull request:** `safe_git` does not turn off a repository's `filter.*`
  drivers, so any daemon-side `checkout`, `add` or `diff` there can run a command the repository
  names. The fix is to give every `safe_git` command `-c filter.<name>.clean= -c
  filter.<name>.smudge= -c filter.<name>.process= -c filter.<name>.required=false` for each
  driver the repository's config and attributes name, or to refuse as `worktrees.rs`'s
  `check_filters` does. That applies to checkpoints and auto-fix too, so it is not this plan's
  change; it should go to the security follow-ups list.

### Stage 2: the throwaway core

- Objective: a new crate `crates/imperium-sandbox` with no OS backend yet: the run folder layout,
  the lock and the stale sweep, the link-safe copy (opens that do not follow links, checks on the
  handle, copy from the handle, links recreated from `readlink`, specials skipped, `nlink`
  reported), the secret-pattern excludes and `--sandbox-include-secret`, the canonicalised
  `--workspace` check, the manifest, extraction (the same link-safe reads; changes, refusals, the
  Windows alias refusals and the final-path check, apply with conflict detection, diff), the disk
  cap's size poll, the clean environment builder and its refusal list, the read-grant floor
  check, the `Backend` trait
  (`probe`, `command(spec) -> Command`) and the `SandboxSpec` type every backend takes.
- Depends on: none (parallel with stage 1).
- Owned paths: `crates/imperium-sandbox/` (new), `Cargo.toml` (workspace member),
  `crates/imperium-policy/` (only a public accessor for the floor's path list, if it lacks one).
- Acceptance checks: unit tests on all three CI runners: links and specials are reported and never
  applied; `.git/` and floored paths are refused; a host change during the run is a conflict;
  reserved and case-colliding names are refused; the copy cap refuses before copying; the sweep
  removes an unlocked folder and keeps a locked one; the environment builder emits only the allow
  list and refuses `*_TOKEN`; `manifest_sha256` is stable across runs of the same tree; a file
  swapped for a link between the walk and the open (test seam) is not followed; a hard-linked
  file is reported with its `nlink`; `.env`, `id_ed25519` and `server.pem` (from `FLOOR_PATHS`)
  and `credentials.json` (one of the added names) are left out and listed in `excluded`, and
  `--sandbox-include-secret .env` copies that one file; a `--workspace` that is the home folder,
  the temporary folder, `<data>`, `~/.ssh`, a folder inside `~/.aws`, a folder containing
  `<config>`, or a link to any of them is refused, while a workspace under home (`~/src/proj`) and
  one under `%TEMP%`/`$TMPDIR` (`<temp>/h1c-x/workspace`) are accepted; on
  the Windows runner `GIT~1`, `.git.`, `a:b` and `name.` are refused and a parent whose final
  path is outside the workspace is refused; the size poll reports `limit: disk` on a folder grown
  past its cap. CI gate green.
- Status: pending
- Outcome:
- Handoff notes: keep extraction independent of the backend: it reads the run folder after the
  sandboxed process tree is gone.

### Stage 3: Linux backend (bubblewrap) and the wrapper

- Objective: the `bwrap` backend (allow-list binds, the run's `tmp/` at `/tmp`, `--unshare-all`,
  `--new-session`, `--cap-drop ALL`, `--die-with-parent`, the seccomp filter against nested user
  namespaces or `--disable-userns` where available, network off unless asked), its probe,
  `imperium-limits` caps, `RLIMIT_FSIZE` and the disk poll, and the per-command timeout; `imperium sandbox exec`, `imperium sandbox status`; the escape
  suite on Linux; CI sets `IMPERIUM_REQUIRE_THROWAWAY=1` on Linux so the suite fails rather than
  skips.
- Depends on: stage 2; `imperium-limits` stage 1 (#337, merged).
- Owned paths: `crates/imperium-sandbox/src/linux.rs`, `crates/imperium-sandbox/tests/escape.rs`,
  `crates/imperium-tools/src/sandbox.rs` (only to share `Mask`, the masks list and the guards as a
  second line; no change to the `os` tier's behaviour), `crates/imperium-cli/src/sandbox.rs` (new),
  `crates/imperium-cli/src/main.rs`, `.github/workflows/ci.yml`, `scripts/check-rust.sh`,
  `docs/05-tools-and-isolation.md` (a "Throwaway sandbox" section).
- Acceptance checks: with `IMPERIUM_REQUIRE_THROWAWAY=1`, the escape suite's lines 1 to 9 pass on
  `ubuntu-22.04` in CI with the bubblewrap version recorded (line 4 by the host listener's
  no-connection window, plus `ENETUNREACH` for the outside address; line 5's
  `/proc/<pid>/environ`; line 7's `unshare -U` and disk cap); with bubblewrap off `PATH` (test seam) `imperium sandbox exec`
  exits 125 with `bubblewrap missing`; `imperium sandbox exec --workspace .. -- python3 -m unittest
  -q` passes a sample test in a scratch layout like H1c's and leaves the host scratch unchanged;
  `$HOME` inside the sandbox is the run's `home/` and is writable, while the run folder's manifest
  and lock are not visible; `os_sandbox.rs` still passes. CI gate green.
- Status: pending
- Outcome:
- Handoff notes: Ubuntu 24.04's AppArmor restricts unprivileged user namespaces except for
  programs with a profile; bubblewrap has one there. Report the probe's reason, never fall back.

### Stage 4: headless runs use the throwaway sandbox

- Objective: a `Sandbox::Throwaway(SandboxSpec)` tier in `imperium-tools`, used by `run_command`
  and background commands; `session.eval_create` with `sandbox` set makes the run folder, copies
  `--workspace`, and starts the session with the copy as its only folder (the original
  environment's deny rules and floor still apply; its grants do not); sandboxed commands that pass
  deny rules and the floor run without asking, everything else that would ask is denied;
  `--allow` applies only here; all `--sandbox-*` flags of `imperium run`; extraction, apply and
  the JSON block at the end; the run folder deleted with the session.
- Depends on: stages 1 and 3 (Linux first; each later backend stage turns it on for its OS).
- Owned paths: `crates/imperium-tools/src/sandbox.rs` (the new variant), `crates/imperium-core/src/eval.rs`,
  `crates/imperium-core/src/eval/`, `crates/imperium-cli/src/eval.rs`,
  `crates/imperium-protocol/src/methods/eval.rs`, `crates/imperium-cli/tests/headless_eval.rs`,
  `docs/03-agent-engine.md`, `docs/05-tools-and-isolation.md`.
- Acceptance checks (Linux CI): a stub-model run that calls `run_command python3 -c
  "open('a.txt','w').write('x')"` and `ls` (no exemption, D10) runs both in the sandbox, the host
  workspace has no `a.txt` without `--sandbox-apply` and has it with; a `.env` canary in the
  caller's workspace is absent from the copy, so `cat .env` and `python3 -c
  "print(open('.env').read())"` both fail with "not found", and `sandbox.excluded` lists it;
  `--permission-mode full` still cannot reach the host (a write to the original
  workspace path fails); the JSON's `changes` and `manifest_sha256` match the files; the run
  folder is gone after the run and after a client killed mid-run; a write-access delegation
  still leaves the host repository's worktrees and branches unchanged. CI gate green.
- Status: pending
- Outcome:
- Handoff notes: writer trees may come back for eval sessions here, but only inside the run
  folder (a worktree of the copy, never of the host repository), and only if a consumer needs
  parallel writers; otherwise they stay off. Code mode stays off until it, too, runs inside the
  throwaway sandbox (a later change; the worker would be launched with the run folder as its
  only folder). See [coordination](#coordination-with-the-permissions-plan); after this stage the
  Harnesses session can run H1c on Linux with the flags in [the answer](#answer-for-the-harnesses-session).
  Notify it on merge.

### Stage 5: Windows backend (AppContainer)

- Objective: `ConfinedLaunch` factored out of `imperium-script::windows::launch` (the worker keeps
  its behaviour and its tests); the `appcontainer` backend with the `Imperium.Sandbox` profile, a
  per-run capability SID, the run folder's protected access list (`SYSTEM`, the user and the
  capability SID only) and its Low label, the `imperium-limits` job, the disk poll, `cmd /C`, and
  no inherited handle; the stale sweep removes a fallback per-run profile with its folder; `imperium sandbox allow-read` and `forget-read`; the probe;
  stage 4 turned on for Windows.
- Depends on: stages 2 and 4.
- Owned paths: `crates/imperium-script/src/windows/` (the factoring only),
  `crates/imperium-sandbox/src/windows.rs`, `crates/imperium-sandbox/tests/escape.rs`,
  `crates/imperium-cli/src/sandbox.rs`, `.github/workflows/ci.yml`, `docs/05-tools-and-isolation.md`.
- Acceptance checks on `windows-latest` with `IMPERIUM_REQUIRE_THROWAWAY=1` (CI sets it on
  Windows from this stage): the whole escape suite, including line 3 (`CredReadW` denied), line 4
  (no connection reaches the host listener, outside is `os error 10013`), line 5 (`OpenProcess` of
  the parent fails), line 9's alias cases, line 10 (two concurrent runs cannot open each other's
  folder; the access list and label are exactly as specified; no inherited handle); with the
  fallback forced (test seam), a stale run's profile is gone after the sweep; `windows_confinement.rs` still passes; the
  H1c-shaped wrapper test passes with the runner's Python granted by `allow-read`; the stage 4
  end-to-end test passes on Windows. CI gate green.
- Status: pending
- Outcome:
- Handoff notes: per-run capability SIDs in an AppContainer token are what Chromium's sandbox
  does; if a non-packaged process cannot carry them, fall back to one profile per run (created and
  deleted with the run) and record the reason. Notify the Harnesses session on merge (the user's
  eval machine is Windows).

### Stage 6: macOS backend (Seatbelt)

- Objective: the `seatbelt` backend from `(deny default)`, its measured `mach-lookup`/`sysctl`
  list, `process-info*` limited to its own processes, canonical (`/private/var/...`) paths, the
  probe, the poll caps, `RLIMIT_FSIZE` and the disk poll; stage 4 turned on for macOS.
- Depends on: stages 2 and 4.
- Owned paths: `crates/imperium-sandbox/src/macos.rs`, `crates/imperium-sandbox/tests/escape.rs`,
  `.github/workflows/ci.yml`, `docs/05-tools-and-isolation.md`.
- Acceptance checks on `macos-latest` with `IMPERIUM_REQUIRE_THROWAWAY=1` (CI sets it on macOS
  from this stage): the whole escape suite (line 3 with a canary keychain item in a temporary
  keychain; line 4 `EPERM` for the outside address and no connection at the host listener; line 5
  `KERN_PROCARGS2` of the parent fails); a run folder given by its `/var/folders/...` spelling
  still works (the profile holds the `/private/var/...` form); `python3`, `git status` and `sh` run in the sandbox;
  the stage 4 end-to-end test passes on macOS. CI gate green.
- Status: pending
- Outcome:
- Handoff notes: record each allowed `mach-lookup` name and why; anything added later needs a
  reason in the same table.

### Stage 7: the container backend and network on

- Objective: `--sandbox-backend container` (mounting only the run folder, `--network none` unless
  asked, the runtime's caps per L5), refused on servers as the tier is; `--sandbox-network on` on
  every backend with the escape suite's control probe.
- Depends on: stages 3 to 6.
- Owned paths: `crates/imperium-sandbox/src/container.rs`, `crates/imperium-sandbox/tests/`,
  `docs/05-tools-and-isolation.md`, `docs/10-configuration.md` (`[sandbox]`).
- Acceptance checks: the escape suite with the container backend where CI has Docker (Linux);
  network on connects to the loopback listener on each OS and network off still fails. CI gate
  green.
- Status: pending
- Outcome:
- Handoff notes: network on on Linux reopens abstract unix sockets (X11), as the `os` tier's
  limits say; document it beside the flag.

## Risks

- **The allow-list breaks tool chains** (a compiler in `~/.cargo`, Python in a home folder). The
  error names the missing path and the flag; no tool cache is opened by default, since a writable
  or readable shared cache is a way to plant or read code.
- **Copy time on large workspaces.** Capped and measured in the JSON (`copy_bytes`); excludes
  exist; revisit overlays past the threshold above.
- **Seatbelt's deprecation.** It still ships; the `os` tier carries the same risk.
- **Apply writes untrusted bytes onto the host.** Only inside `--workspace`, never `.git/` or the
  floor's paths, never through a link; consumers run the files only in the sandbox.
- **Stage 1 breaks callers relying on `full` to run host commands,** and evals whose write
  delegations used worktrees. Deliberate (the user's rule); the pull request says so.
- **A spawn point added later without the flag check.** Stage 1's spawn-point list test fails
  when a new spawn function appears unchecked.
- **The secret patterns miss a secret** (a token in `config.yaml`). The copy is still sandboxed
  with no network, but a secret the sandbox can read can still leave. A command's output goes back
  into the model's context, so with a hosted root model the secret reaches that provider; it can
  also leave through the run's reply, the journal or applied files. The patterns are a default,
  not a guarantee: `--sandbox-exclude` covers project-specific files, and a workspace holding
  live credentials should not be given to a hosted model at all.

## Open decisions

- **O1. Backend order.** Recommendation: Linux (stage 3), then Windows (stage 5), then macOS
  (stage 6), because the evals run on the user's Windows machine. The alternative is the brief's
  smallest-first order with macOS second.
- **O2. A network allow list.** Recommendation: none until an eval needs one; it would be a
  daemon-side proxy on a socket bound into the sandbox, which bubblewrap and AppContainer can both
  carry. Until then the network is off or wholly on.
- **O3. Who adds `dontAsk`.** Recommendation: permissions stage 5, as planned; this plan's stage 4
  only routes and decides, and uses stage 5's mode if it has landed.
- **O4. Unattended daemon sessions** (schedules, project agents, auto-fix). Recommendation: a
  follow-up plan that reuses `Sandbox::Throwaway` with results applied as a commit on the
  session's branch; until then they keep today's behaviour (asks denied).
- **O5. Python outside the system folders.** Recommendation: explicit `--sandbox-read` (and
  `allow-read` on Windows), not an automatic read grant of the resolved interpreter's folder,
  which could silently open a home folder.

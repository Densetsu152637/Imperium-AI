//! Goal 1 of the resource caps plan: every place in the workspace that starts a process goes
//! through `imperium-limits`, or is on this list with its reason. A new spawn site fails this
//! test until it is moved into a unit or listed here, and an entry whose file no longer has a
//! spawn site fails it too, so the list cannot rot.

use std::path::{Path, PathBuf};

/// Builds the command only: a unit (or a stage-owned launcher) starts it.
const BUILDS: &str = "builds the command; a cap unit starts it";
const ONE_SHOT: &str = "one-shot daemon probe or opener with no tree to cap";
const USER: &str = "the user's own CLI, client or desktop process, not an agent-driven path";
const TEST_ONLY: &str = "spawns only inside tests";
const OWN_UNIT: &str = "starts its process in a unit of its own (job, cgroup or poll)";
const GIT_PENDING: &str = "daemon git/gh helper still on std Command: moves to \
     imperium_tools::internal::output_blocking (68/4 follow-up)";
const MODELS: &str = "local runtimes: 68/5";
const TERMINAL: &str = "terminal panes: 68/7";

const ALLOWED: &[(&str, &str)] = &[
    ("apps/desktop/src-tauri/src/browser.rs", ONE_SHOT),
    ("apps/desktop/src-tauri/src/daemon.rs", USER),
    ("crates/imperium-cli/src/autostart.rs", USER),
    ("crates/imperium-cli/src/pack.rs", USER),
    ("crates/imperium-cli/src/remote.rs", USER),
    ("crates/imperium-client/src/launch.rs", USER),
    ("crates/imperium-config/src/environment.rs", TEST_ONLY),
    ("crates/imperium-config/src/secrets_dir.rs", TEST_ONLY),
    ("crates/imperium-core/src/app_identity/linux.rs", ONE_SHOT),
    ("crates/imperium-core/src/app_identity/macos.rs", ONE_SHOT),
    ("crates/imperium-core/src/app_identity/windows.rs", ONE_SHOT),
    ("crates/imperium-core/src/autofix.rs", GIT_PENDING),
    ("crates/imperium-core/src/autofix/review.rs", GIT_PENDING),
    ("crates/imperium-core/src/checkpoints.rs", GIT_PENDING),
    ("crates/imperium-core/src/cloud/mod.rs", ONE_SHOT),
    ("crates/imperium-core/src/extension_install.rs", BUILDS),
    ("crates/imperium-core/src/files/open.rs", ONE_SHOT),
    ("crates/imperium-core/src/harnesses.rs", TEST_ONLY),
    ("crates/imperium-core/src/lifetime.rs", TEST_ONLY),
    ("crates/imperium-core/src/llama_runtime.rs", MODELS),
    ("crates/imperium-core/src/marketplaces.rs", GIT_PENDING),
    ("crates/imperium-core/src/merge.rs", GIT_PENDING),
    ("crates/imperium-core/src/peer.rs", TEST_ONLY),
    ("crates/imperium-core/src/plugin_install.rs", GIT_PENDING),
    ("crates/imperium-core/src/plugin_records.rs", TEST_ONLY),
    ("crates/imperium-core/src/pr_monitor.rs", GIT_PENDING),
    ("crates/imperium-core/src/review.rs", GIT_PENDING),
    ("crates/imperium-core/src/rpc.rs", TEST_ONLY),
    ("crates/imperium-core/src/rpc/terminal.rs", TEST_ONLY),
    ("crates/imperium-core/src/safe_git.rs", GIT_PENDING),
    ("crates/imperium-core/src/state/merge.rs", GIT_PENDING),
    ("crates/imperium-core/src/state/sessions.rs", TEST_ONLY),
    ("crates/imperium-core/src/state/workspaces.rs", ONE_SHOT),
    ("crates/imperium-core/src/terminal/shell.rs", TERMINAL),
    ("crates/imperium-core/src/worktrees.rs", GIT_PENDING),
    ("crates/imperium-core/src/writers.rs", GIT_PENDING),
    ("crates/imperium-engine/src/scope_store.rs", TEST_ONLY),
    ("crates/imperium-engine/src/spill.rs", TEST_ONLY),
    ("crates/imperium-extensions/src/lib.rs", TEST_ONLY),
    ("crates/imperium-extensions/src/skills.rs", TEST_ONLY),
    ("crates/imperium-github/src/git.rs", BUILDS),
    ("crates/imperium-github/src/lib.rs", BUILDS),
    ("crates/imperium-github/src/secret.rs", BUILDS),
    ("crates/imperium-ipc/src/inherited_fds.rs", BUILDS),
    ("crates/imperium-ipc/src/landlock_exec.rs", BUILDS),
    ("crates/imperium-ipc/src/windows/process.rs", OWN_UNIT),
    ("crates/imperium-local/src/gpu.rs", ONE_SHOT),
    ("crates/imperium-local/src/hardware.rs", ONE_SHOT),
    ("crates/imperium-local/src/ledger.rs", TEST_ONLY),
    ("crates/imperium-local/src/ncm_runtime.rs", MODELS),
    ("crates/imperium-local/src/process.rs", MODELS),
    ("crates/imperium-local/src/runtime_check.rs", MODELS),
    ("crates/imperium-local/src/searxng_env.rs", MODELS),
    ("crates/imperium-local/src/speech.rs", MODELS),
    ("crates/imperium-local/src/vllm_env.rs", MODELS),
    ("crates/imperium-local/src/wsl.rs", MODELS),
    ("crates/imperium-mcp/src/servers.rs", BUILDS),
    ("crates/imperium-media/src/attachments.rs", TEST_ONLY),
    ("crates/imperium-policy/src/rules/bash.rs", TEST_ONLY),
    ("crates/imperium-pty/src/lib.rs", TERMINAL),
    ("crates/imperium-pty/src/supervisor.rs", TERMINAL),
    ("crates/imperium-sandbox/src/backend.rs", BUILDS),
    ("crates/imperium-sandbox/src/exec.rs", BUILDS),
    ("crates/imperium-sandbox/src/linux.rs", BUILDS),
    (
        "crates/imperium-script-worker/src/bin/confinement_probe.rs",
        TEST_ONLY,
    ),
    (
        "crates/imperium-script-worker/src/bin/windows_probe.rs",
        TEST_ONLY,
    ),
    ("crates/imperium-script/src/process.rs", OWN_UNIT),
    ("crates/imperium-script/src/windows/launch.rs", OWN_UNIT),
    ("crates/imperium-tools/src/caps.rs", BUILDS),
    ("crates/imperium-tools/src/confine/linux.rs", BUILDS),
    ("crates/imperium-tools/src/confine/macos.rs", BUILDS),
    ("crates/imperium-tools/src/confine/mod.rs", BUILDS),
    ("crates/imperium-tools/src/exec.rs", BUILDS),
    ("crates/imperium-tools/src/internal.rs", BUILDS),
    ("crates/imperium-tools/src/mentions.rs", ONE_SHOT),
    ("crates/imperium-tools/src/processes.rs", BUILDS),
    (
        "crates/imperium-tools/src/project_worktrees.rs",
        GIT_PENDING,
    ),
    ("crates/imperium-tools/src/runtime.rs", BUILDS),
    ("crates/imperium-tools/src/sandbox.rs", BUILDS),
    ("crates/imperium-tools/src/sandbox_landlock.rs", BUILDS),
    ("crates/imperium-tools/src/workspace.rs", GIT_PENDING),
    ("crates/imperium-web/src/browser/testing.rs", TEST_ONLY),
    ("crates/imperium-web/src/download.rs", ONE_SHOT),
    ("crates/imperium-web/src/launch.rs", OWN_UNIT),
];

const MARKERS: &[&str] = &[
    "Command::new",
    "Command::from",
    "process::Command",
    "use tokio::process",
    "CreateProcess",
    "spawn_command",
    "openpty",
];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn every_spawn_site_is_in_a_unit_or_listed_with_its_reason() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    sources(&root.join("apps/desktop/src-tauri/src"), &mut files);
    if let Ok(crates) = std::fs::read_dir(root.join("crates")) {
        for krate in crates.flatten() {
            if krate.file_name() != "imperium-limits" {
                sources(&krate.path().join("src"), &mut files);
            }
        }
    }
    let mut found = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        if MARKERS.iter().any(|marker| text.contains(marker)) {
            let relative = file
                .strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            found.push(relative);
        }
    }
    found.sort();
    let unlisted: Vec<_> = found
        .iter()
        .filter(|path| !ALLOWED.iter().any(|(listed, _)| listed == path))
        .collect();
    assert!(
        unlisted.is_empty(),
        "a process is started outside imperium-limits in {unlisted:?}: start it in a unit \
         (imperium_tools::run_capped, start_supervised or internal::output) or list it here \
         with its reason"
    );
    let stale: Vec<_> = ALLOWED
        .iter()
        .filter(|(listed, _)| !found.iter().any(|path| path == listed))
        .map(|(listed, _)| listed)
        .collect();
    assert!(
        stale.is_empty(),
        "no longer a spawn site, drop from the list: {stale:?}"
    );
}

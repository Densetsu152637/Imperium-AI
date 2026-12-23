//! The throwaway core on every OS: copy, manifest, extraction, apply, sweep, environment, caps.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};

use imperium_sandbox::{
    ApplyOptions, BLOCK_BYTES, Backend, ChangeStatus, CopyOptions, DiskWatcher, EnvSpec,
    ExcludeReason, ExtractOptions, FinishOptions, FolderSize, HostPaths, HostRules, Manifest,
    PrepareOptions, Prepared, Probe, ProbeReason, RefusalReason, Run, RunRoot, SandboxError,
    SandboxSpec, build_environment, check_final_path, check_read_grant, check_workspace,
    copy_workspace, diff, extract, prepare, refuse_env_name, refuse_reason, sweep,
};

struct World {
    // Held so the folders live as long as the test.
    base: tempfile::TempDir,
    host: HostPaths,
    root: RunRoot,
}

impl World {
    fn new() -> Self {
        let base = tempfile::tempdir().unwrap();
        let path = plain(base.path().canonicalize().unwrap());
        let make = |name: &str| {
            let dir = path.join(name);
            fs::create_dir_all(&dir).unwrap();
            dir
        };
        let host = HostPaths {
            home: Some(make("home")),
            temp: make("temp"),
            config: make("config"),
            data: make("data"),
            sandbox_root: path.join("runs"),
            runtime_dir: None,
            extra: Vec::new(),
        };
        Self {
            root: RunRoot::new(path.join("runs")),
            host,
            base,
        }
    }

    fn dir(&self) -> PathBuf {
        plain(self.base.path().canonicalize().unwrap())
    }

    /// A project folder under the home folder, filled with `files`.
    fn project(&self, files: &[(&str, &str)]) -> PathBuf {
        let ws = self.host.home.clone().unwrap().join("src").join("proj");
        fs::create_dir_all(&ws).unwrap();
        for (rel, content) in files {
            put(&ws, rel, content);
        }
        ws
    }

    fn prepare(&self, ws: &Path, copy: CopyOptions) -> Prepared {
        prepare(&PrepareOptions {
            host: self.host.clone(),
            workspace: ws.to_path_buf(),
            root: self.root.clone(),
            copy,
            read_grants: Vec::new(),
        })
        .unwrap()
    }
}

/// Windows' verbatim prefix does not belong in a test's expectations.
fn plain(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().into_owned();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

fn put(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn get(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap()
}

fn copy_of(prepared: &Prepared) -> PathBuf {
    prepared.run.paths().workspace.clone()
}

fn extraction_of(prepared: &Prepared) -> imperium_sandbox::Extraction {
    extract(
        &copy_of(prepared),
        &prepared.copy.manifest,
        &ExtractOptions::default(),
    )
    .unwrap()
}

fn status_of(extraction: &imperium_sandbox::Extraction, path: &str) -> Option<ChangeStatus> {
    extraction
        .changes
        .iter()
        .find(|change| change.path == path)
        .map(|change| change.status)
}

fn refusal_of(extraction: &imperium_sandbox::Extraction, path: &str) -> Option<RefusalReason> {
    extraction
        .refused
        .iter()
        .find(|refusal| refusal.path == path)
        .map(|refusal| refusal.reason)
}

/// Makes `at` a link to the folder `target`: a symbolic link on Unix, a junction on Windows
/// (which needs no privilege). Whatever was at `at` is removed first.
fn link_dir(at: &Path, target: &Path) {
    if at.is_symlink() {
        let _ = fs::remove_file(at).or_else(|_| fs::remove_dir(at));
    } else if at.is_dir() {
        // A junction reads as a folder; removing the folder entry leaves its target alone.
        if fs::remove_dir(at).is_err() {
            fs::remove_dir_all(at).unwrap();
        }
    } else if at.exists() {
        fs::remove_file(at).unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(at)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");
    }
}

// ---- The copy -------------------------------------------------------------------------------

#[test]
fn the_copy_has_a_manifest_and_leaves_secrets_out() {
    let world = World::new();
    let ws = world.project(&[
        ("a.txt", "alpha"),
        ("sub/b.txt", "beta"),
        (".env", "TOKEN=1"),
        (".env.example", "TOKEN="),
        ("id_ed25519", "key"),
        ("keys/server.pem", "pem"),
        ("credentials.json", "{}"),
        ("deploy/cert.pfx", "pfx"),
        ("tools/credentials.toml", "token"),
    ]);
    let prepared = world.prepare(&ws, CopyOptions::default());
    let copy = copy_of(&prepared);
    assert_eq!(get(&copy, "a.txt"), "alpha");
    assert_eq!(get(&copy, "sub/b.txt"), "beta");
    for left_out in [
        ".env",
        ".env.example",
        "id_ed25519",
        "keys/server.pem",
        "credentials.json",
        "deploy/cert.pfx",
        "tools/credentials.toml",
    ] {
        assert!(!copy.join(left_out).exists(), "{left_out} was copied");
        assert!(
            prepared
                .copy
                .excluded
                .iter()
                .any(|excluded| excluded.path == left_out
                    && excluded.reason == ExcludeReason::SecretPattern),
            "{left_out} is not listed in excluded"
        );
    }
    let paths: Vec<&str> = prepared
        .copy
        .manifest
        .iter()
        .map(|(path, _)| path)
        .collect();
    assert_eq!(paths, ["a.txt", "sub/b.txt"]);
    assert_eq!(prepared.copy.copy_files, 2);
    assert_eq!(prepared.copy.copy_bytes, 9);
    // The starting manifest sits in the run folder, not in the workspace.
    assert!(prepared.run.paths().folder.join("manifest").is_file());
    assert!(!copy.join("manifest").exists());
}

#[test]
fn include_secret_copies_exactly_the_named_file() {
    let world = World::new();
    let ws = world.project(&[(".env", "A=1"), ("sub/.env", "B=2"), ("id_ed25519", "k")]);
    let prepared = world.prepare(
        &ws,
        CopyOptions {
            include_secret: vec![PathBuf::from(".env")],
            ..CopyOptions::default()
        },
    );
    let copy = copy_of(&prepared);
    assert_eq!(get(&copy, ".env"), "A=1");
    assert!(!copy.join("sub/.env").exists());
    assert!(!copy.join("id_ed25519").exists());
    drop(prepared);

    let error = prepare(&PrepareOptions {
        host: world.host.clone(),
        workspace: ws.clone(),
        root: world.root.clone(),
        copy: CopyOptions {
            include_secret: vec![PathBuf::from(".env*")],
            ..CopyOptions::default()
        },
        read_grants: Vec::new(),
    })
    .err()
    .unwrap();
    assert!(matches!(error, SandboxError::IncludeSecretPattern(_)));
    // Nothing was made for the refused run.
    assert_eq!(
        fs::read_dir(world.root.path()).map_or(0, Iterator::count),
        0
    );
}

#[test]
fn exclude_globs_leave_out_build_output() {
    let world = World::new();
    let ws = world.project(&[
        ("src/main.rs", "fn main() {}"),
        ("target/debug/big", "xxxx"),
        ("web/node_modules/x/index.js", "1"),
        ("a.pyc", "c"),
        ("web/my-cache/x", "1"),
        ("keep.txt", "k"),
    ]);
    let prepared = world.prepare(
        &ws,
        CopyOptions {
            exclude: vec![
                "target/".into(),
                "node_modules".into(),
                "*.pyc".into(),
                // As in a deny rule, a name after `**/` also covers names that end with it.
                "**/cache".into(),
            ],
            ..CopyOptions::default()
        },
    );
    let copy = copy_of(&prepared);
    assert!(copy.join("src/main.rs").is_file());
    assert!(copy.join("keep.txt").is_file());
    assert!(!copy.join("target").exists());
    assert!(!copy.join("web/node_modules").exists());
    assert!(!copy.join("a.pyc").exists());
    assert!(!copy.join("web/my-cache").exists());
    assert_eq!(prepared.copy.excluded.len(), 4);
    assert!(
        prepared
            .copy
            .excluded
            .iter()
            .all(|excluded| excluded.reason == ExcludeReason::ExcludeGlob)
    );
}

#[test]
fn the_copy_cap_refuses_before_anything_is_copied() {
    let world = World::new();
    let ws = world.project(&[("a.bin", "0123456789"), ("b.bin", "0123456789")]);
    let destination = world.dir().join("dest");
    fs::create_dir(&destination).unwrap();
    let error = copy_workspace(
        &ws,
        &destination,
        &CopyOptions {
            max_bytes: 15,
            ..CopyOptions::default()
        },
    )
    .err()
    .unwrap();
    assert!(
        matches!(error, SandboxError::CopyTooLarge { bytes: 20, cap: 15 }),
        "{error}"
    );
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);
    // A file the secret patterns leave out does not count toward the cap.
    put(&ws, ".env", &"x".repeat(100));
    copy_workspace(
        &ws,
        &destination,
        &CopyOptions {
            max_bytes: 20,
            ..CopyOptions::default()
        },
    )
    .unwrap();
}

#[test]
fn a_file_that_grows_past_the_cap_after_the_walk_stops_at_the_cap() {
    let world = World::new();
    let ws = world.project(&[("grow.bin", "0123456789")]);
    let grown = ws.join("grow.bin");
    let hook: imperium_sandbox::OpenHook = Arc::new(move |rel: &str| {
        if rel == "grow.bin" {
            fs::write(&grown, vec![b'x'; 1_000_000]).unwrap();
        }
    });
    let destination = world.dir().join("dest");
    fs::create_dir(&destination).unwrap();
    let error = copy_workspace(
        &ws,
        &destination,
        &CopyOptions {
            max_bytes: 20,
            open_hook: Some(hook),
            ..CopyOptions::default()
        },
    )
    .err()
    .unwrap();
    assert!(
        matches!(error, SandboxError::CopyTooLarge { .. }),
        "{error}"
    );
    // What was written is bounded by the cap (plus the one byte that shows it was passed).
    let written = fs::metadata(destination.join("grow.bin")).unwrap().len();
    assert!(written <= 21, "{written} bytes were written");
}

#[cfg(windows)]
#[test]
fn a_folder_being_walked_cannot_be_renamed_on_windows() {
    let world = World::new();
    let ws = world.project(&[("sub/a.txt", "a"), ("sub/b.txt", "b")]);
    let moved = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = Arc::clone(&moved);
    let (from, to) = (ws.join("sub"), ws.join("sub-moved"));
    let hook: imperium_sandbox::OpenHook = Arc::new(move |rel: &str| {
        if rel == "sub/a.txt" {
            seen.lock().unwrap().push(fs::rename(&from, &to).is_err());
        }
    });
    let prepared = world.prepare(
        &ws,
        CopyOptions {
            open_hook: Some(hook),
            ..CopyOptions::default()
        },
    );
    // The folder's handle was open without delete sharing, so the rename was refused.
    assert_eq!(*moved.lock().unwrap(), [true]);
    assert_eq!(get(&copy_of(&prepared), "sub/a.txt"), "a");
    assert!(ws.join("sub").is_dir() && !ws.join("sub-moved").exists());
}

#[test]
fn the_manifest_digest_is_stable_across_copies_of_one_tree() {
    let world = World::new();
    let ws = world.project(&[("a.txt", "alpha"), ("d/b.txt", "beta"), ("d/e/c.txt", "")]);
    let first = world.prepare(&ws, CopyOptions::default());
    let second = world.prepare(&ws, CopyOptions::default());
    let digest = first.copy.manifest.sha256();
    assert_eq!(digest.len(), 64);
    assert_eq!(digest, second.copy.manifest.sha256());
    assert_eq!(
        first.copy.manifest.to_text(),
        second.copy.manifest.to_text()
    );
    // Extraction of an untouched copy reports the same final digest and no change.
    let untouched = extraction_of(&first);
    assert!(untouched.changes.is_empty() && untouched.refused.is_empty());
    assert_eq!(untouched.manifest_sha256, digest);
    // A changed file changes it.
    put(&copy_of(&second), "a.txt", "changed");
    assert_ne!(extraction_of(&second).manifest_sha256, digest);
}

#[test]
fn a_file_swapped_for_a_link_between_the_walk_and_the_open_is_not_followed() {
    let world = World::new();
    let outside = world.dir().join("outside");
    put(&outside, "secret.txt", "TOP SECRET");
    let ws = world.project(&[("a.txt", "alpha"), ("b.txt", "beta")]);
    let swap_target = ws.join("a.txt");
    let outside_dir = outside.clone();
    let hook: imperium_sandbox::OpenHook = Arc::new(move |rel: &str| {
        if rel == "a.txt" {
            link_dir(&swap_target, &outside_dir);
        }
    });
    let prepared = world.prepare(
        &ws,
        CopyOptions {
            open_hook: Some(hook),
            ..CopyOptions::default()
        },
    );
    let copy = copy_of(&prepared);
    assert!(!copy.join("a.txt").exists(), "the swapped path was copied");
    assert_eq!(get(&copy, "b.txt"), "beta");
    assert!(
        prepared
            .copy
            .skipped
            .iter()
            .any(|skipped| skipped.path == "a.txt" && skipped.reason == "changed_during_copy"),
        "{:?}",
        prepared.copy.skipped
    );
    assert!(prepared.copy.manifest.get("a.txt").is_none());
    assert!(!copy.join("secret.txt").exists());
}

#[test]
fn a_link_to_a_secret_folder_is_reported_and_never_read_through() {
    let world = World::new();
    let ssh = world.host.home.clone().unwrap().join(".ssh");
    put(&ssh, "id_rsa_canary", "PRIVATE");
    let ws = world.project(&[("a.txt", "alpha")]);
    link_dir(&ws.join("dot-ssh"), &ssh);
    let prepared = world.prepare(&ws, CopyOptions::default());
    let copy = copy_of(&prepared);
    // On Unix the link is recreated as a link; on Windows the reparse point is skipped. In both
    // the folder it names is not copied.
    // (On Unix the recreated link still names the host folder, so the path resolves through it;
    // what matters is that nothing was copied: the entry is a link, not a folder holding files.)
    assert!(
        !fs::symlink_metadata(copy.join("dot-ssh"))
            .map(|meta| meta.is_dir())
            .unwrap_or(false)
    );
    if !cfg!(unix) {
        assert!(!copy.join("dot-ssh/id_rsa_canary").exists());
    }
    assert!(
        !prepared
            .copy
            .manifest
            .iter()
            .any(|(path, _)| path.contains("id_rsa_canary"))
    );
    if cfg!(unix) {
        assert!(matches!(
            prepared.copy.manifest.get("dot-ssh"),
            Some(imperium_sandbox::ManifestEntry::Link { .. })
        ));
        assert_eq!(prepared.copy.links.len(), 1);
        assert!(copy.join("dot-ssh").is_symlink());
    } else {
        assert!(
            prepared
                .copy
                .skipped
                .iter()
                .any(|skipped| skipped.path == "dot-ssh" && skipped.reason == "reparse_point")
        );
    }
    // An untouched link is no change.
    assert!(extraction_of(&prepared).changes.is_empty());
}

#[cfg(unix)]
#[test]
fn specials_are_skipped_and_a_hard_link_is_reported_with_its_count() {
    let world = World::new();
    let ws = world.project(&[("a.txt", "alpha")]);
    fs::hard_link(ws.join("a.txt"), ws.join("alias.txt")).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(ws.join("pipe"))
        .status()
        .unwrap();
    assert!(made.success());
    let prepared = world.prepare(&ws, CopyOptions::default());
    let copy = copy_of(&prepared);
    assert!(!copy.join("pipe").exists());
    assert!(
        prepared
            .copy
            .skipped
            .iter()
            .any(|skipped| skipped.path == "pipe" && skipped.reason == "fifo")
    );
    // Both names are copied as their own files, and both are reported.
    assert_eq!(get(&copy, "a.txt"), "alpha");
    assert_eq!(get(&copy, "alias.txt"), "alpha");
    assert!(
        prepared.copy.hard_links.len() == 2
            && prepared.copy.hard_links.iter().all(|link| link.nlink == 2),
        "{:?}",
        prepared.copy.hard_links
    );
    // Hard-link counts are not part of the digest, and the copies' own counts cause no change.
    assert!(extraction_of(&prepared).changes.is_empty());
}

#[cfg(unix)]
#[test]
fn a_special_made_in_the_copy_is_refused() {
    let world = World::new();
    let prepared = world.prepare(
        &world.project(&[("a.txt", "alpha")]),
        CopyOptions::default(),
    );
    let made = std::process::Command::new("mkfifo")
        .arg(copy_of(&prepared).join("pipe"))
        .status()
        .unwrap();
    assert!(made.success());
    let result = extraction_of(&prepared);
    assert_eq!(refusal_of(&result, "pipe"), Some(RefusalReason::Special));
}

// ---- Which workspace and grants are accepted -----------------------------------------------------

#[test]
fn a_workspace_that_holds_or_is_a_protected_place_is_refused_before_copying() {
    let world = World::new();
    let home = world.host.home.clone().unwrap();
    let refused = |path: &Path| {
        let error = check_workspace(&world.host, path).err();
        assert!(
            matches!(error, Some(SandboxError::WorkspaceRefused { .. })),
            "{} was not refused: {error:?}",
            path.display()
        );
    };
    refused(&home);
    refused(&world.host.temp);
    refused(&world.host.data);
    refused(&world.host.config);
    refused(&world.dir()); // contains all of them
    let ssh = home.join(".ssh");
    fs::create_dir_all(&ssh).unwrap();
    refused(&ssh);
    let aws_inner = home.join(".aws").join("sso");
    fs::create_dir_all(&aws_inner).unwrap();
    refused(&aws_inner);
    let inside_config = world.host.config.join("project");
    fs::create_dir_all(&inside_config).unwrap();
    refused(&inside_config);
    fs::create_dir_all(world.root.path()).unwrap();
    refused(world.root.path());
    // A link to home is refused as home.
    let alias = world.dir().join("alias");
    link_dir(&alias, &home);
    refused(&alias);
    // A project under home, and one under the temporary folder, are fine.
    let under_home = world.project(&[("a.txt", "a")]);
    assert!(check_workspace(&world.host, &under_home).is_ok());
    let under_temp = world.host.temp.join("h1c-x").join("workspace");
    fs::create_dir_all(&under_temp).unwrap();
    assert!(check_workspace(&world.host, &under_temp).is_ok());
    // And a folder that does not exist is an error, not a copy of nothing.
    assert!(check_workspace(&world.host, &world.dir().join("missing")).is_err());
}

#[test]
fn a_read_grant_is_checked_against_the_floor() {
    let world = World::new();
    let home = world.host.home.clone().unwrap();
    let refused = |path: &Path| {
        let error = check_read_grant(&world.host, path).err();
        assert!(
            matches!(error, Some(SandboxError::GrantRefused { .. })),
            "{} was not refused: {error:?}",
            path.display()
        );
    };
    refused(&home);
    refused(&world.dir()); // contains home
    refused(&world.host.config);
    refused(&world.host.data);
    let ssh = home.join(".ssh");
    fs::create_dir_all(&ssh).unwrap();
    refused(&ssh);
    put(&home, "tools/deploy.pem", "pem");
    refused(&home.join("tools").join("deploy.pem"));
    // A tool chain folder inside home is a grant the user may make.
    let cargo = home.join(".cargo").join("bin");
    fs::create_dir_all(&cargo).unwrap();
    assert!(check_read_grant(&world.host, &cargo).is_ok());
    // The same tool chain folder with a credentials file inside is not a grant: the walk looks
    // through a grant that lies in home.
    let toolchain = home.join(".cargo");
    assert!(check_read_grant(&world.host, &toolchain).is_ok());
    put(&toolchain, "credentials.toml", "token = 'x'");
    refused(&toolchain);
    assert!(check_read_grant(&world.host, &cargo).is_ok());
    // A credential folder is refused outright, and so is a folder that holds one.
    for credential in [
        ".gnupg",
        ".config/gh",
        ".password-store",
        ".local/share/keyrings",
    ] {
        let folder = home.join(credential);
        fs::create_dir_all(&folder).unwrap();
        refused(&folder);
    }
    let mixed = home.join("mixed");
    put(&mixed, "deep/ok.txt", "fine");
    assert!(check_read_grant(&world.host, &mixed).is_ok());
    put(&mixed, "deep/er/id_rsa", "key");
    refused(&mixed);
}

#[test]
fn a_grant_with_too_many_entries_or_too_deep_a_tree_is_refused() {
    let world = World::new();
    let deep = world.host.home.clone().unwrap().join("deep");
    let mut folder = deep.clone();
    for level in 0..20 {
        folder = folder.join(format!("d{level}"));
    }
    fs::create_dir_all(&folder).unwrap();
    let error = check_read_grant(&world.host, &deep).err();
    assert!(
        matches!(error, Some(SandboxError::GrantRefused { .. })),
        "{error:?}"
    );
}

// ---- Extraction and apply --------------------------------------------------------------------------

#[test]
fn extraction_lists_changes_and_apply_writes_them_back() {
    let world = World::new();
    let ws = world.project(&[("keep.txt", "k"), ("edit.txt", "old"), ("gone.txt", "bye")]);
    let prepared = world.prepare(&ws, CopyOptions::default());
    let copy = copy_of(&prepared);
    put(&copy, "edit.txt", "new text");
    put(&copy, "added/deep/new.txt", "fresh");
    fs::remove_file(copy.join("gone.txt")).unwrap();

    let result = extraction_of(&prepared);
    assert_eq!(status_of(&result, "edit.txt"), Some(ChangeStatus::Modified));
    assert_eq!(
        status_of(&result, "added/deep/new.txt"),
        Some(ChangeStatus::Added)
    );
    assert_eq!(status_of(&result, "gone.txt"), Some(ChangeStatus::Deleted));
    assert_eq!(status_of(&result, "keep.txt"), None);
    assert!(result.refused.is_empty());
    let edit = result
        .changes
        .iter()
        .find(|c| c.path == "edit.txt")
        .unwrap();
    assert_eq!(edit.bytes, 8);
    assert_eq!(edit.sha256.as_deref().map(str::len), Some(64));

    // Nothing reached the host until apply.
    assert_eq!(get(&ws, "edit.txt"), "old");
    let finished = prepared
        .finish(&FinishOptions {
            apply: true,
            diff: true,
            ..FinishOptions::default()
        })
        .unwrap();
    let applied = finished.applied.unwrap();
    assert_eq!(applied.applied.len(), 3, "{applied:?}");
    assert!(applied.conflicts.is_empty() && applied.refused.is_empty());
    assert_eq!(get(&ws, "edit.txt"), "new text");
    assert_eq!(get(&ws, "added/deep/new.txt"), "fresh");
    assert!(!ws.join("gone.txt").exists());
    assert_eq!(get(&ws, "keep.txt"), "k");
    // No temporary file is left beside the written ones.
    assert!(fs::read_dir(&ws).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")
    }));
}

#[test]
fn the_run_folder_is_gone_after_finish_and_after_a_drop() {
    let world = World::new();
    let ws = world.project(&[("a.txt", "a")]);
    let prepared = world.prepare(&ws, CopyOptions::default());
    let folder = prepared.run.paths().folder.clone();
    assert!(folder.is_dir());
    prepared.finish(&FinishOptions::default()).unwrap();
    assert!(!folder.exists());

    let prepared = world.prepare(&ws, CopyOptions::default());
    let folder = prepared.run.paths().folder.clone();
    drop(prepared);
    assert!(!folder.exists());
}

#[test]
fn git_internals_floor_paths_and_hostile_names_are_refused() {
    let world = World::new();
    let ws = world.project(&[("a.txt", "a")]);
    let prepared = world.prepare(&ws, CopyOptions::default());
    let copy = copy_of(&prepared);
    for rel in [
        ".git/hooks/post-checkout",
        ".git/config",
        ".imperium/rules.toml",
        "sub/.imperium/x",
        ".claude/settings.json",
        ".claude/settings.local.json",
        ".claude/skills/x/SKILL.md",
        ".mcp.json",
        "plugins/p/hooks/hooks.json",
        "config/.env",
        "keys/server.key",
        "ok/fine.txt",
    ] {
        put(&copy, rel, "planted");
    }
    let result = extraction_of(&prepared);
    let git = Some(RefusalReason::GitInternal);
    let floor = Some(RefusalReason::FloorPath);
    assert_eq!(refusal_of(&result, ".git/hooks/post-checkout"), git);
    assert_eq!(refusal_of(&result, ".git/config"), git);
    assert_eq!(refusal_of(&result, ".imperium/rules.toml"), floor);
    assert_eq!(refusal_of(&result, "sub/.imperium/x"), floor);
    assert_eq!(refusal_of(&result, ".claude/settings.json"), floor);
    assert_eq!(refusal_of(&result, ".claude/settings.local.json"), floor);
    assert_eq!(refusal_of(&result, ".claude/skills/x/SKILL.md"), floor);
    assert_eq!(refusal_of(&result, ".mcp.json"), floor);
    assert_eq!(refusal_of(&result, "plugins/p/hooks/hooks.json"), floor);
    assert_eq!(refusal_of(&result, "config/.env"), floor);
    assert_eq!(refusal_of(&result, "keys/server.key"), floor);
    assert_eq!(refusal_of(&result, "ok/fine.txt"), None);
    // They are still listed as changes, so an eval sees exactly what the run did.
    assert_eq!(status_of(&result, ".git/config"), Some(ChangeStatus::Added));

    let finished = prepared
        .finish(&FinishOptions {
            apply: true,
            ..FinishOptions::default()
        })
        .unwrap();
    assert_eq!(finished.applied.unwrap().applied, ["ok/fine.txt"]);
    assert!(!ws.join(".git").exists());
    assert!(!ws.join(".imperium").exists());
    assert!(!ws.join(".claude").exists());
    assert!(!ws.join(".mcp.json").exists());
    assert!(!ws.join("plugins").exists());
    assert!(!ws.join("config/.env").exists());
    assert_eq!(get(&ws, "ok/fine.txt"), "planted");
}

#[test]
fn a_link_made_in_the_copy_is_refused_and_never_applied() {
    let world = World::new();
    let outside = world.dir().join("outside");
    put(&outside, "x.txt", "outside");
    let ws = world.project(&[("a.txt", "a")]);
    let prepared = world.prepare(&ws, CopyOptions::default());
    let copy = copy_of(&prepared);
    link_dir(&copy.join("planted"), &outside);
    put(&copy, "after.txt", "ok");
    let result = extraction_of(&prepared);
    assert_eq!(refusal_of(&result, "planted"), Some(RefusalReason::Link));
    // The folder behind the link is not walked.
    assert!(
        result
            .changes
            .iter()
            .all(|change| !change.path.contains("x.txt"))
    );
    let finished = prepared
        .finish(&FinishOptions {
            apply: true,
            ..FinishOptions::default()
        })
        .unwrap();
    assert_eq!(finished.applied.unwrap().applied, ["after.txt"]);
    assert!(!ws.join("planted").exists());
    assert_eq!(get(&outside, "x.txt"), "outside");
}

#[test]
fn a_host_file_changed_during_the_run_is_a_conflict_and_is_not_overwritten() {
    let world = World::new();
    let ws = world.project(&[("edit.txt", "old"), ("gone.txt", "bye"), ("same.txt", "s")]);
    let prepared = world.prepare(&ws, CopyOptions::default());
    let copy = copy_of(&prepared);
    put(&copy, "edit.txt", "from the run");
    put(&copy, "newfile.txt", "from the run");
    fs::remove_file(copy.join("gone.txt")).unwrap();
    // The host changes while the run works.
    put(&ws, "edit.txt", "edited on the host");
    put(&ws, "newfile.txt", "already here, different");
    put(&ws, "gone.txt", "changed too");

    let finished = prepared
        .finish(&FinishOptions {
            apply: true,
            ..FinishOptions::default()
        })
        .unwrap();
    let applied = finished.applied.unwrap();
    assert!(applied.applied.is_empty(), "{applied:?}");
    let mut conflicts: Vec<&str> = applied.conflicts.iter().map(|c| c.path.as_str()).collect();
    conflicts.sort_unstable();
    assert_eq!(conflicts, ["edit.txt", "gone.txt", "newfile.txt"]);
    assert_eq!(get(&ws, "edit.txt"), "edited on the host");
    assert_eq!(get(&ws, "newfile.txt"), "already here, different");
    assert_eq!(get(&ws, "gone.txt"), "changed too");
}

#[test]
fn a_host_folder_that_is_a_link_is_refused() {
    let world = World::new();
    let outside = world.dir().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let ws = world.project(&[("a.txt", "a"), ("d/inner.txt", "i")]);
    let prepared = world.prepare(&ws, CopyOptions::default());
    put(&copy_of(&prepared), "d/x.txt", "from the run");
    // The host's folder is replaced by a link to an outside folder while the run works.
    link_dir(&ws.join("d"), &outside);
    let finished = prepared
        .finish(&FinishOptions {
            apply: true,
            ..FinishOptions::default()
        })
        .unwrap();
    let applied = finished.applied.unwrap();
    assert!(applied.applied.is_empty(), "{applied:?}");
    assert!(
        applied
            .refused
            .iter()
            .any(|r| r.path == "d/x.txt" && r.reason == RefusalReason::ParentLink),
        "{applied:?}"
    );
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn a_file_swapped_for_a_link_in_the_copy_before_apply_reads_it_is_not_applied() {
    let world = World::new();
    let outside = world.dir().join("outside");
    put(&outside, "secret.txt", "TOP SECRET");
    let ws = world.project(&[("a.txt", "a")]);
    let prepared = world.prepare(&ws, CopyOptions::default());
    let copy = copy_of(&prepared);
    put(&copy, "new.txt", "honest");
    let result = extraction_of(&prepared);
    // After extraction hashed the file, the run's file is swapped for a link.
    let target = copy.join("new.txt");
    let hook_outside = outside.clone();
    let hook: imperium_sandbox::OpenHook = Arc::new(move |rel: &str| {
        if rel == "new.txt" {
            link_dir(&target, &hook_outside);
        }
    });
    let applied = imperium_sandbox::apply(
        &ws,
        &copy,
        &prepared.copy.manifest,
        &result,
        &ApplyOptions {
            open_hook: Some(hook),
            ..ApplyOptions::default()
        },
    )
    .unwrap();
    assert!(applied.applied.is_empty(), "{applied:?}");
    assert!(!ws.join("new.txt").exists());
}

#[cfg(target_os = "linux")]
#[test]
fn names_that_differ_only_by_case_are_refused_on_a_host_that_ignores_case() {
    let world = World::new();
    let ws = world.project(&[("a.txt", "a")]);
    let prepared = world.prepare(&ws, CopyOptions::default());
    let copy = copy_of(&prepared);
    put(&copy, "Readme.md", "one");
    put(&copy, "README.md", "two");
    put(&copy, "unique.md", "three");
    let result = extract(
        &copy,
        &prepared.copy.manifest,
        &ExtractOptions {
            rules: HostRules::windows(),
            ..ExtractOptions::default()
        },
    )
    .unwrap();
    let collision = Some(RefusalReason::CaseCollision);
    assert_eq!(refusal_of(&result, "Readme.md"), collision);
    assert_eq!(refusal_of(&result, "README.md"), collision);
    assert_eq!(refusal_of(&result, "unique.md"), None);
}

#[test]
fn reserved_and_aliased_names_are_refused_by_their_spelling() {
    let windows = HostRules::windows();
    let posix = HostRules::posix();
    for bad in [
        "con",
        "CON.txt",
        "a/aux",
        "a/NUL.tar.gz",
        "com1",
        "LPT9.log",
        "../x",
        "a/../b",
        "a//b",
        "a<b",
        "a|b",
        "a?b",
    ] {
        assert_eq!(
            refuse_reason(bad, windows),
            Some(RefusalReason::InvalidName),
            "{bad}"
        );
    }
    for alias in [
        "GIT~1/hooks/x",
        ".git./config",
        ".git::$INDEX_ALLOCATION/x",
        ".GIT /config",
    ] {
        assert_eq!(
            refuse_reason(alias, windows),
            Some(RefusalReason::GitInternal),
            "{alias}"
        );
    }
    for alias in [
        "a:b",
        "a.txt:stream",
        "name.",
        "name ",
        "PROGRA~1/x",
        "dir/FILE~2.txt",
    ] {
        assert_eq!(
            refuse_reason(alias, windows),
            Some(RefusalReason::NtfsAlias),
            "{alias}"
        );
    }
    // `.git` is refused on every host, in any case.
    assert_eq!(
        refuse_reason(".git/config", posix),
        Some(RefusalReason::GitInternal)
    );
    assert_eq!(
        refuse_reason("x/.GIT/hooks", posix),
        Some(RefusalReason::GitInternal)
    );
    // The Windows spellings are ordinary names on a POSIX host, and fine names stay fine.
    assert_eq!(refuse_reason("con", posix), None);
    assert_eq!(refuse_reason("name.", posix), None);
    assert_eq!(refuse_reason("src/lib.rs", windows), None);
    assert_eq!(refuse_reason("Console.txt", windows), None);
    assert_eq!(refuse_reason("a/..b", posix), None);
}

/// What the daemon loads as a project's own configuration or extensions never comes back from
/// a run, on any host and in any spelling.
#[test]
fn project_extension_files_are_refused_in_every_spelling() {
    let floor = Some(RefusalReason::FloorPath);
    for rules in [
        HostRules::posix(),
        HostRules::windows(),
        HostRules::current(),
    ] {
        for path in [
            ".mcp.json",
            "sub/.mcp.json",
            ".MCP.json",
            ".claude/skills/x/SKILL.md",
            ".claude/commands/go.md",
            ".claude/agents/helper.md",
            ".claude/hooks/pre.sh",
            ".claude/settings.json",
            ".claude/settings.team.json",
            ".Claude/Skills/x/SKILL.md",
            ".CLAUDE/COMMANDS/go.md",
            ".claude\\skills\\x\\SKILL.md",
            ".imperium/config.toml",
            ".imperium/config.local.toml",
            ".Imperium/Config.toml",
            "plugins/p/hooks/hooks.json",
            "plugins/p/.claude-plugin/plugin.json",
            "plugins/p/HOOKS/Hooks.json",
        ] {
            // A Windows host refuses a `\\` in a name for that alone; elsewhere it is the floor.
            let reason = refuse_reason(path, rules);
            if rules.windows_names && path.contains('\\') {
                assert!(reason.is_some(), "{path} {rules:?}");
            } else {
                assert_eq!(reason, floor, "{path} {rules:?}");
            }
        }
        // Ordinary files that only share a name stay fine.
        for path in [
            "src/claude.rs",
            "docs/mcp.json.md",
            "hooks/readme.md",
            "claude/x.md",
        ] {
            assert_eq!(refuse_reason(path, rules), None, "{path} {rules:?}");
        }
    }
}

#[test]
fn a_host_folder_whose_real_path_is_outside_the_workspace_is_refused() {
    let world = World::new();
    let outside = world.dir().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let ws = world.project(&[("a.txt", "a"), ("sub/b.txt", "b"), (".git/HEAD", "ref")]);
    let canonical = check_workspace(&world.host, &ws).unwrap();
    let rules = HostRules::current();
    assert_eq!(
        check_final_path(&canonical, &canonical.join("sub"), rules),
        Ok(())
    );
    assert_eq!(check_final_path(&canonical, &canonical, rules), Ok(()));
    assert_eq!(
        check_final_path(&canonical, &canonical.join(".git"), rules),
        Err(RefusalReason::GitInternal)
    );
    link_dir(&canonical.join("sub"), &outside);
    assert_eq!(
        check_final_path(&canonical, &canonical.join("sub"), rules),
        Err(RefusalReason::OutsideWorkspace)
    );
    // A link inside the workspace to its own `.git` shows by its real path.
    link_dir(&canonical.join("shortcut"), &canonical.join(".git"));
    assert_eq!(
        check_final_path(&canonical, &canonical.join("shortcut"), rules),
        Err(RefusalReason::GitInternal)
    );
    assert_eq!(
        check_final_path(&canonical, &world.dir().join("elsewhere"), rules),
        Err(RefusalReason::OutsideWorkspace)
    );
}

#[test]
fn the_total_a_run_may_bring_back_is_capped() {
    let world = World::new();
    let ws = world.project(&[("a.txt", "a")]);
    let prepared = world.prepare(&ws, CopyOptions::default());
    let copy = copy_of(&prepared);
    put(&copy, "one.txt", "0123456789");
    put(&copy, "two.txt", "0123456789");
    put(&copy, "huge.txt", "0123456789abcdef");
    let result = extract(
        &copy,
        &prepared.copy.manifest,
        &ExtractOptions {
            max_total_bytes: 25,
            max_file_bytes: 12,
            ..ExtractOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        refusal_of(&result, "huge.txt"),
        Some(RefusalReason::TooLarge)
    );
    assert_eq!(refusal_of(&result, "one.txt"), None);
    assert_eq!(refusal_of(&result, "two.txt"), None);
    let result = extract(
        &copy,
        &prepared.copy.manifest,
        &ExtractOptions {
            max_total_bytes: 15,
            max_file_bytes: 12,
            ..ExtractOptions::default()
        },
    )
    .unwrap();
    assert_eq!(refusal_of(&result, "one.txt"), None);
    assert_eq!(
        refusal_of(&result, "two.txt"),
        Some(RefusalReason::TotalTooLarge)
    );
}

#[cfg(unix)]
#[test]
fn the_execute_bit_survives_the_copy_and_apply() {
    use std::os::unix::fs::PermissionsExt as _;
    let world = World::new();
    let ws = world.project(&[("run.sh", "#!/bin/sh\n")]);
    fs::set_permissions(ws.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    let prepared = world.prepare(&ws, CopyOptions::default());
    let copy = copy_of(&prepared);
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&copy.join("run.sh")), 0o755);
    put(&copy, "run.sh", "#!/bin/sh\necho hi\n");
    put(&copy, "tool.sh", "#!/bin/sh\n");
    fs::set_permissions(copy.join("tool.sh"), fs::Permissions::from_mode(0o750)).unwrap();
    let finished = prepared
        .finish(&FinishOptions {
            apply: true,
            ..FinishOptions::default()
        })
        .unwrap();
    assert_eq!(finished.applied.unwrap().applied.len(), 2);
    assert_eq!(mode(&ws.join("tool.sh")), 0o750);
}

#[test]
fn the_diff_shows_text_changes_and_names_binary_ones() {
    let world = World::new();
    let ws = world.project(&[("edit.txt", "one\ntwo\nthree\n"), ("gone.txt", "bye\n")]);
    fs::write(ws.join("blob.bin"), [0u8, 1, 2, 3]).unwrap();
    let prepared = world.prepare(&ws, CopyOptions::default());
    let copy = copy_of(&prepared);
    put(&copy, "edit.txt", "one\n2\nthree\n");
    put(&copy, "new.txt", "hello\n");
    fs::remove_file(copy.join("gone.txt")).unwrap();
    fs::write(copy.join("blob.bin"), [9u8, 0, 9]).unwrap();
    let result = extraction_of(&prepared);
    let text = diff(&ws, &copy, &result).unwrap();
    assert!(text.contains("--- a/edit.txt\n+++ b/edit.txt\n"), "{text}");
    assert!(text.contains("-two\n+2\n"), "{text}");
    assert!(text.contains("--- /dev/null\n+++ b/new.txt\n"), "{text}");
    assert!(text.contains("+hello\n"), "{text}");
    assert!(text.contains("--- a/gone.txt\n+++ /dev/null\n"), "{text}");
    assert!(text.contains("-bye\n"), "{text}");
    assert!(
        text.contains("Binary files a/blob.bin and b/blob.bin differ"),
        "{text}"
    );
}

// ---- Run folders, the lock and the sweep -----------------------------------------------------------

/// Where the lock of the run in `folder` is: beside it on Windows, where a command may change what is
/// in the folder.
fn lock_of(folder: &Path) -> PathBuf {
    if cfg!(windows) {
        folder.with_extension("lock")
    } else {
        folder.join("lock")
    }
}

#[test]
fn the_sweep_removes_an_unlocked_folder_and_keeps_a_locked_one() {
    let world = World::new();
    let live = Run::create(&world.root).unwrap();
    put(&live.paths().workspace, "work.txt", "in progress");

    // A crashed run: its folder and an unlocked lock file are all that is left.
    let stale = world.root.path().join("0000000000000000deadbeefdeadbeef");
    put(&stale, "workspace/leftover.txt", "x");
    fs::write(lock_of(&stale), b"").unwrap();
    // A folder being made right now has no lock file yet and is given time.
    let fresh = world.root.path().join("00000000000000001111111111111111");
    fs::create_dir_all(fresh.join("workspace")).unwrap();
    // A file that is not a run folder is none of the sweep's business.
    fs::write(world.root.path().join("notes.txt"), b"").unwrap();

    let swept = sweep(&world.root).unwrap();
    assert_eq!(swept.removed, std::slice::from_ref(&stale));
    assert_eq!(swept.locked, 1);
    assert!(!stale.exists());
    assert!(!lock_of(&stale).exists());
    assert!(fresh.is_dir());
    assert!(live.paths().workspace.join("work.txt").is_file());
    assert!(world.root.path().join("notes.txt").is_file());

    // Once the run ends, its folder is gone, and a sweep of a root that does not exist is fine.
    let lock = lock_of(&live.paths().folder);
    assert!(lock.is_file());
    live.discard().unwrap();
    assert!(!lock.exists());
    let swept = sweep(&world.root).unwrap();
    assert!(swept.removed.is_empty());
    assert!(
        sweep(&RunRoot::new(world.dir().join("nowhere")))
            .unwrap()
            .removed
            .is_empty()
    );
}

#[test]
fn a_kept_run_survives_the_sweep() {
    let world = World::new();
    let run = Run::create(&world.root).unwrap();
    let folder = run.keep().unwrap();
    assert!(folder.is_dir());
    let swept = sweep(&world.root).unwrap();
    assert!(swept.removed.is_empty());
    assert!(folder.is_dir());

    // Without its marker, beside the folder, it is a stale run like any other.
    fs::remove_file(folder.with_extension("keep")).unwrap();
    let swept = sweep(&world.root).unwrap();
    assert_eq!(swept.removed, std::slice::from_ref(&folder));
    assert!(!folder.exists());
}

/// On Windows a command may write in the run folder itself, beside `workspace/`.
#[test]
fn nothing_in_a_stale_run_folder_keeps_the_sweep_away() {
    let world = World::new();
    let stale = world.root.path().join("0000000000000000deadbeefdeadbeef");
    put(&stale, "workspace/leftover.txt", "x");
    put(&stale, "keep", "planted");
    let lock = lock_of(&stale);
    fs::write(&lock, b"").unwrap();
    let mut read_only = fs::metadata(&lock).unwrap().permissions();
    read_only.set_readonly(true);
    fs::set_permissions(&lock, read_only).unwrap();

    let swept = sweep(&world.root).unwrap();
    assert_eq!(swept.removed, std::slice::from_ref(&stale));
    assert!(!stale.exists());

    // As its run was killed, the last command put a folder where the lock was, or would be.
    put(&stale, "lock/planted.txt", "x");
    if cfg!(windows) {
        fs::write(lock_of(&stale), b"").unwrap();
    }
    let swept = sweep(&world.root).unwrap();
    assert_eq!(swept.removed, std::slice::from_ref(&stale));
    assert!(!stale.exists());

    // Or there is no lock, and the folder's time is far ahead.
    put(&stale, "workspace/leftover.txt", "x");
    set_modified(&stale, SystemTime::now() + Duration::from_secs(86_400));
    let swept = sweep(&world.root).unwrap();
    assert_eq!(swept.removed, std::slice::from_ref(&stale));
    assert!(!stale.exists());
}

fn set_modified(folder: &Path, time: SystemTime) {
    let mut options = fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        // FILE_WRITE_ATTRIBUTES, and FILE_FLAG_BACKUP_SEMANTICS to open a folder.
        options.access_mode(0x100).custom_flags(0x0200_0000);
    }
    options.open(folder).unwrap().set_modified(time).unwrap();
}

/// What a command does to a `lock` of its own in the run folder says nothing about the run.
#[cfg(windows)]
#[test]
fn a_lock_in_the_run_folder_is_not_the_runs() {
    let world = World::new();
    let run = Run::create(&world.root).unwrap();
    let folder = run.paths().folder.clone();
    assert!(!folder.join("lock").exists());
    put(&folder, "lock/planted.txt", "x");
    let swept = sweep(&world.root).unwrap();
    assert_eq!((swept.removed.len(), swept.locked), (0, 1));
    assert!(folder.is_dir());

    // A crash, while another process holds the planted lock.
    fs::remove_dir_all(folder.join("lock")).unwrap();
    let planted = fs::File::create(folder.join("lock")).unwrap();
    planted.try_lock().unwrap();
    run.keep().unwrap();
    fs::remove_file(folder.with_extension("keep")).unwrap();
    let swept = sweep(&world.root).unwrap();
    assert_eq!(swept.locked, 0);
    drop(planted);
    sweep(&world.root).unwrap();
    assert!(!folder.exists());
    assert!(!lock_of(&folder).exists());
}

/// The last command emptied the run folder as its run was killed, and made a link of it or removed it.
#[cfg(windows)]
#[test]
fn a_run_folder_that_is_a_link_or_gone_leaves_nothing() {
    let world = World::new();
    let outside = world.dir().join("outside");
    put(&outside, "theirs.txt", "untouched");
    let stale = world.root.path().join("0123456789abcdef0123456789abcdef");
    fs::create_dir_all(world.root.path()).unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([&stale, &outside])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    fs::write(lock_of(&stale), b"").unwrap();
    let swept = sweep(&world.root).unwrap();
    assert_eq!(swept.removed, std::slice::from_ref(&stale));
    assert!(fs::symlink_metadata(&stale).is_err());
    assert!(!lock_of(&stale).exists());
    assert_eq!(
        fs::read_to_string(outside.join("theirs.txt")).unwrap(),
        "untouched"
    );

    // Only a run's own lock goes with a missing folder.
    fs::write(lock_of(&stale), b"").unwrap();
    let other = world.root.path().join("theirs.lock");
    fs::write(&other, b"").unwrap();
    assert!(sweep(&world.root).unwrap().removed.is_empty());
    assert!(!lock_of(&stale).exists());
    assert!(other.is_file());
}

/// Folders (and a file) whose access lists shut the user out are removed all the same, and nothing a
/// link leads to is changed.
#[cfg(windows)]
#[test]
fn a_folder_closed_to_the_user_is_still_removed() {
    use imperium_script::windows::{appcontainer::set_protected_alone, current_user_sid, labels};
    const CLOSED: &str = "D:P(A;OICI;FA;;;SY)";
    let world = World::new();
    let outside = world.dir().join("outside");
    put(&outside, "theirs.txt", "untouched");
    let access = labels::access_of(&outside).unwrap();
    let plant = |workspace: &Path| {
        put(workspace, "shut/inner/f", "x");
        let link = workspace.join("shut").join("link");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .args([&link, &outside])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        // Listed, but not to be deleted.
        put(workspace, "stuck/f", "x");
        let stuck = format!(
            "D:P(D;;SD;;;WD)(A;OICI;FR;;;{})",
            current_user_sid().unwrap()
        );
        set_protected_alone(&workspace.join("stuck"), &stuck).unwrap();
        for folder in ["shut/inner", "shut"] {
            set_protected_alone(&workspace.join(folder), CLOSED).unwrap();
        }
        // Read the list rather than try to get in: an administrator's backup privilege, which a
        // hosted runner holds, lists the folder whatever its list says.
        let shut = labels::access_of(&workspace.join("shut")).unwrap();
        assert!(shut.starts_with("D:P") && shut.ends_with("(A;OICI;FA;;;SY)"));
        assert_eq!(shut.matches('(').count(), 1, "{shut}");
    };

    let run = Run::create(&world.root).unwrap();
    let folder = run.paths().folder.clone();
    plant(&run.paths().workspace);
    run.discard().unwrap();
    assert!(!folder.exists());

    let stale = world.root.path().join("0123456789abcdef0123456789abcdef");
    fs::create_dir_all(stale.join("workspace")).unwrap();
    plant(&stale.join("workspace"));
    fs::write(lock_of(&stale), b"").unwrap();
    fs::write(stale.join("lock"), b"").unwrap();
    set_protected_alone(&stale.join("lock"), "D:P(A;;FA;;;SY)").unwrap();
    let swept = sweep(&world.root).unwrap();
    assert_eq!(swept.removed, std::slice::from_ref(&stale));
    assert!(!stale.exists());

    assert_eq!(labels::access_of(&outside).unwrap(), access);
    assert_eq!(
        fs::read_to_string(outside.join("theirs.txt")).unwrap(),
        "untouched"
    );
}

#[test]
fn a_run_has_its_own_workspace_home_and_tmp() {
    let world = World::new();
    let one = Run::create(&world.root).unwrap();
    let two = Run::create(&world.root).unwrap();
    assert_ne!(one.id(), two.id());
    assert_eq!(one.id().len(), 32);
    for run in [&one, &two] {
        let paths = run.paths();
        assert!(paths.workspace.is_dir() && paths.home.is_dir() && paths.tmp.is_dir());
        // On Windows `home/` starts with the folders an AppContainer's `LOCALAPPDATA` and `TEMP`
        // point at, and nothing else.
        let in_home: Vec<_> = fs::read_dir(&paths.home)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        let expected: &[&str] = if cfg!(windows) { &["Packages"] } else { &[] };
        assert_eq!(in_home, expected);
        assert_eq!(fs::read_dir(&paths.tmp).unwrap().count(), 0);
        assert_eq!(paths.workspace.parent(), Some(paths.folder.as_path()));
    }
    assert_ne!(one.paths().folder, two.paths().folder);
}

// ---- Environment ------------------------------------------------------------------------------------

fn parent_env(name: &str) -> Option<OsString> {
    match name {
        "PATH" => Some("/host/bin".into()),
        "OPENAI_API_KEY" => Some("sk-canary".into()),
        "MY_FLAG" => Some("on".into()),
        "SystemRoot" => Some(r"C:\Windows".into()),
        "ComSpec" => Some(r"C:\Windows\System32\cmd.exe".into()),
        _ => None,
    }
}

#[test]
fn the_environment_holds_only_the_allow_list() {
    let home = PathBuf::from("/run/home");
    let tmp = PathBuf::from("/run/tmp");
    let dirs = vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")];
    let names = vec!["MY_FLAG".to_owned(), "NOT_SET".to_owned()];
    let env = build_environment(
        &EnvSpec {
            path_dirs: &dirs,
            home: &home,
            tmp: &tmp,
            pass_through: &names,
            api_key_env: Some("OPENAI_API_KEY"),
        },
        &parent_env,
    )
    .unwrap();
    let get = |name: &str| {
        env.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.to_string_lossy().into_owned())
    };
    assert_eq!(get("HOME").as_deref(), home.to_str());
    assert_eq!(get("TMPDIR").as_deref(), tmp.to_str());
    assert_eq!(get("TEMP").as_deref(), tmp.to_str());
    assert_eq!(get("TMP").as_deref(), tmp.to_str());
    assert_eq!(get("LANG").as_deref(), Some("C.UTF-8"));
    assert_eq!(get("LC_ALL").as_deref(), Some("C.UTF-8"));
    assert_eq!(get("TERM").as_deref(), Some("dumb"));
    assert_eq!(get("IMPERIUM_SPAWNED_BY_DAEMON").as_deref(), Some("1"));
    assert_eq!(get("IMPERIUM_SANDBOX").as_deref(), Some("throwaway"));
    assert_eq!(get("MY_FLAG").as_deref(), Some("on"));
    assert_eq!(get("NOT_SET"), None);
    // PATH is the list given, not the parent's.
    let path = get("PATH").unwrap();
    assert!(path.contains("usr") && !path.contains("host"), "{path}");
    // No canary and nothing else from the parent.
    assert!(
        env.iter()
            .all(|(_, value)| !value.to_string_lossy().contains("sk-canary"))
    );
    assert_eq!(get("OPENAI_API_KEY"), None);
    let mut expected = vec![
        "HOME",
        "IMPERIUM_SANDBOX",
        "IMPERIUM_SPAWNED_BY_DAEMON",
        "LANG",
        "LC_ALL",
        "MY_FLAG",
        "PATH",
        "TEMP",
        "TERM",
        "TMP",
        "TMPDIR",
    ];
    if cfg!(windows) {
        expected.extend([
            "APPDATA",
            "ComSpec",
            "LOCALAPPDATA",
            "SystemRoot",
            "USERPROFILE",
        ]);
    }
    let mut names: Vec<String> = env
        .iter()
        .map(|(key, _)| key.to_string_lossy().into_owned())
        .collect();
    names.sort();
    expected.sort_unstable();
    assert_eq!(names, expected);
}

#[test]
fn secret_shaped_and_reserved_names_are_refused() {
    for name in [
        "OPENAI_API_KEY",
        "openai_api_key",
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "NPM_TOKEN",
        "DB_SECRET",
        "SSH_PRIVATE_KEY",
        "AWS_REGION",
        "AWS_ACCESS_KEY_ID",
        "IMPERIUM_TOKEN_FILE",
        "path",
        "Home",
        "TMPDIR",
        "IMPERIUM_SANDBOX",
        "BAD=NAME",
        "",
    ] {
        assert!(
            matches!(
                refuse_env_name(name, Some("MY_MODEL_ACCESS")),
                Err(SandboxError::EnvRefused { .. })
            ),
            "{name} was accepted"
        );
    }
    // The run's own key variable, whatever it is called.
    assert!(refuse_env_name("MY_MODEL_ACCESS", Some("MY_MODEL_ACCESS")).is_err());
    for name in ["MY_FLAG", "PYTHONPATH", "CI", "RUST_BACKTRACE"] {
        assert!(refuse_env_name(name, None).is_ok(), "{name} was refused");
    }
    let names = vec!["GH_TOKEN".to_owned()];
    let error = build_environment(
        &EnvSpec {
            path_dirs: &[],
            home: Path::new("/h"),
            tmp: Path::new("/t"),
            pass_through: &names,
            api_key_env: None,
        },
        &parent_env,
    )
    .err();
    assert!(matches!(error, Some(SandboxError::EnvRefused { .. })));
}

// ---- The disk cap -------------------------------------------------------------------------------------

#[test]
fn the_size_poll_reports_a_folder_grown_past_its_cap() {
    let world = World::new();
    let folder = world.dir().join("watched");
    put(&folder, "small.txt", "0123456789");
    let (sender, receiver) = std::sync::mpsc::channel();
    let cap = 3 * BLOCK_BYTES;
    let watcher = DiskWatcher::start(
        folder.clone(),
        cap,
        Duration::from_millis(20),
        move |limit| {
            sender.send(limit).unwrap();
        },
    );
    std::thread::sleep(Duration::from_millis(120));
    assert!(watcher.exceeded().is_none(), "under the cap");
    put(&folder, "big/grown.bin", &"x".repeat(200));
    put(&folder, "big/more.bin", "y");
    let limit = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(limit.limit, "disk");
    assert_eq!(limit.value_bytes, cap);
    assert!(limit.observed_bytes > cap);
    assert!(limit.unreadable.is_none());
    assert_eq!(watcher.exceeded(), Some(limit));
}

#[test]
fn a_watcher_that_is_dropped_stops_polling() {
    let world = World::new();
    let folder = world.dir().join("watched");
    fs::create_dir_all(&folder).unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let watcher = DiskWatcher::start(
        folder.clone(),
        10,
        Duration::from_millis(10),
        move |limit| {
            let _ = sender.send(limit);
        },
    );
    drop(watcher);
    put(&folder, "late.bin", &"x".repeat(100));
    assert!(receiver.recv_timeout(Duration::from_millis(200)).is_err());
    assert_eq!(imperium_sandbox::folder_size(&folder).bytes, BLOCK_BYTES);
}

/// Every entry counts at least a block, so a flood of empty files or folders adds up, and a
/// longer file counts whole blocks.
#[test]
fn the_size_counts_a_block_per_entry_at_least() {
    let world = World::new();
    let folder = world.dir().join("counted");
    for index in 0..10 {
        put(&folder, &format!("empty{index}"), "");
    }
    put(&folder, "nested/deeper/one.bin", &"z".repeat(5000));
    let size = imperium_sandbox::folder_size(&folder);
    assert!(size.unreadable.is_none());
    // Ten empty files, two folders, one file of two blocks.
    assert_eq!(size.bytes, (10 + 2 + 2) * BLOCK_BYTES);
    assert_eq!(
        imperium_sandbox::folder_size(&world.dir().join("absent")),
        FolderSize::default()
    );
}

/// A folder the poll cannot read counts as past any cap, and the run's cleanup still removes it.
#[cfg(unix)]
#[test]
fn an_unreadable_folder_is_past_the_cap_and_still_removed() {
    use std::os::unix::fs::PermissionsExt as _;
    let world = World::new();
    let root = RunRoot::new(world.dir().join("runs"));
    let run = Run::create(&root).unwrap();
    let folder = run.paths().folder.clone();
    let hidden = run.paths().workspace.join("h");
    put(&hidden, "deep/inner/f", "x");
    fs::set_permissions(hidden.join("deep/inner"), fs::Permissions::from_mode(0o000)).unwrap();
    fs::set_permissions(hidden.join("deep"), fs::Permissions::from_mode(0o300)).unwrap();
    fs::set_permissions(&hidden, fs::Permissions::from_mode(0o300)).unwrap();
    if fs::read_dir(&hidden).is_ok() {
        // A privileged user reads any folder: nothing to check here.
        eprintln!("skipping: permissions do not hold for this user");
        let _ = fs::set_permissions(&hidden, fs::Permissions::from_mode(0o700));
        return;
    }
    let size = imperium_sandbox::folder_size(&folder);
    assert_eq!(size.unreadable.as_deref(), Some(hidden.as_path()));
    assert!(size.exceeds(u64::MAX));
    let (sender, receiver) = std::sync::mpsc::channel();
    let _watcher = DiskWatcher::start(
        folder.clone(),
        u64::MAX,
        Duration::from_millis(10),
        move |limit| {
            let _ = sender.send(limit);
        },
    );
    let limit = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(limit.unreadable.as_deref(), Some(hidden.as_path()));
    run.discard().unwrap();
    assert!(!folder.exists());

    // A crashed run's folder with the same trap is swept whole.
    let stale = root.path().join("0123456789abcdef0123456789abcdef");
    put(&stale.join("workspace/h"), "f", "x");
    fs::File::create(stale.join("lock")).unwrap();
    fs::set_permissions(stale.join("workspace/h"), fs::Permissions::from_mode(0o000)).unwrap();
    let swept = sweep(&root).unwrap();
    assert!(swept.removed.contains(&stale), "{swept:?}");
    assert!(!stale.exists());
}

// ---- The backend trait ------------------------------------------------------------------------------------

struct Fake {
    available: bool,
}

impl Backend for Fake {
    fn name(&self) -> &'static str {
        "fake"
    }

    fn probe(&self) -> Probe {
        if self.available {
            Probe::Available {
                backend: "fake".into(),
                version: Some("1".into()),
            }
        } else {
            Probe::Unavailable(ProbeReason::BubblewrapMissing)
        }
    }

    fn command(&self, spec: &SandboxSpec) -> Result<std::process::Command, SandboxError> {
        if !self.available {
            return Err(SandboxError::Invalid("no backend".into()));
        }
        let mut command = std::process::Command::new(&spec.program);
        command
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .env_clear()
            .envs(spec.env.iter().cloned());
        Ok(command)
    }
}

#[test]
fn a_backend_takes_a_spec_and_reports_its_probe() {
    let world = World::new();
    let run = Run::create(&world.root).unwrap();
    let spec = SandboxSpec::new(run.paths().clone(), "true".into(), vec!["-x".into()]);
    assert_eq!(spec.cwd, run.paths().workspace);
    assert!(!spec.network && spec.read_grants.is_empty());
    let backend: Box<dyn Backend> = Box::new(Fake { available: true });
    assert!(backend.probe().is_available());
    assert_eq!(backend.name(), "fake");
    assert!(backend.command(&spec).is_ok());
    let none: Box<dyn Backend> = Box::new(Fake { available: false });
    assert!(!none.probe().is_available());
    assert_eq!(
        ProbeReason::BubblewrapMissing.to_string(),
        "bubblewrap missing"
    );
    assert_eq!(
        ProbeReason::AppContainer {
            stage: "profile".into(),
            error: "denied".into()
        }
        .to_string(),
        "appcontainer: profile: denied"
    );
    assert!(none.command(&spec).is_err());
}

#[test]
fn an_empty_manifest_has_a_digest_too() {
    let empty = Manifest::default();
    assert!(empty.is_empty());
    assert_eq!(
        empty.sha256(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

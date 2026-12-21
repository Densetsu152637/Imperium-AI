use super::*;

#[test]
pub(super) fn a_build_installed_beside_the_users_folders_is_told_by_its_layout() {
    let exe = std::env::consts::EXE_SUFFIX;
    let server = |path: &str| PathBuf::from(format!("{path}{exe}"));
    assert_eq!(
        beside_build(&server("/models/llama.cpp/b12900/bin/llama-server")),
        Some(PathBuf::from("/models/llama.cpp/b12900"))
    );
    assert_eq!(
        beside_build(&server("/models/llama.cpp/b12900/BIN/llama-server")),
        Some(PathBuf::from("/models/llama.cpp/b12900"))
    );
    for path in [
        "/models/llama.cpp/llama-b12900-bin-win/llama-server",
        "/models/llama.cpp/b12900/llama-server",
        "/models/llama.cpp/bfoo/bin/llama-server",
        "/models/llama.cpp/b/bin/llama-server",
        "/usr/bin/llama-server",
        "llama-server",
    ] {
        assert_eq!(beside_build(&server(path)), None, "{path}");
    }
}

pub(super) fn resolved(source: &'static str, pack: &str) -> Resolved {
    Resolved {
        source,
        pack: pack.into(),
        server: PathBuf::from("llama-server"),
        check: None,
    }
}

#[test]
pub(super) fn nothing_installs_while_local_models_are_off() {
    let home = tempfile::tempdir().unwrap();
    let hardware = Hardware {
        gpus: Vec::new(),
        ram_total_bytes: 16 << 30,
        ram_available_bytes: 8 << 30,
        cpu_cores: 8,
        unified_memory: false,
        overridden: false,
        vram_overridden: false,
    };
    let mut settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
        .settings()
        .unwrap();
    // No runtime is installed, so with local models on the build would be installed.
    let missing = Resolved {
        server: home.path().join("nothing-here"),
        ..resolved(SOURCE_PACK, "linux-x64-cpu")
    };
    assert!(!settings.models.local.enabled, "off by default");
    let off = DaemonState::new(
        imperium_config::Paths::under(home.path()),
        settings.clone(),
        None,
    );
    assert_eq!(decide(&off, &missing, &hardware), AutoInstall::Keep);
    settings.models.local.enabled = true;
    let on = DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    assert_eq!(decide(&on, &missing, &hardware), AutoInstall::Missing);
}

#[test]
pub(super) fn backends_are_named_from_the_build_or_the_devices() {
    let cuda = [("CUDA0".to_string(), true)];
    assert_eq!(
        backend_label(&resolved(SOURCE_PACK, "windows-x64-cuda13"), &[]),
        "CUDA 13"
    );
    assert_eq!(
        backend_label(&resolved(SOURCE_PACK, "linux-x64-cpu"), &[]),
        "CPU"
    );
    assert_eq!(
        backend_label(&resolved(SOURCE_DETECTED, "x"), &cuda),
        "CUDA"
    );
    assert_eq!(
        backend_label(&resolved(SOURCE_DETECTED, "x"), &[("Vulkan0".into(), true)]),
        "Vulkan"
    );
    assert_eq!(
        backend_label(&resolved(SOURCE_CUSTOM, "x"), &[("CPU".into(), false)]),
        "CPU"
    );
}

pub(super) fn quiet_state(home: &Path) -> Arc<DaemonState> {
    let mut settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
        .settings()
        .unwrap();
    settings.models.local.enabled = true;
    settings.runtime.llamacpp.backend = "cpu".into();
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

pub(super) fn cpu_machine() -> Hardware {
    Hardware {
        gpus: Vec::new(),
        ram_total_bytes: 16 << 30,
        ram_available_bytes: 8 << 30,
        cpu_cores: 8,
        unified_memory: false,
        overridden: false,
        vram_overridden: false,
    }
}

pub(super) fn custom(server: &Path) -> Resolved {
    Resolved {
        source: SOURCE_CUSTOM,
        pack: "x".into(),
        server: server.to_path_buf(),
        check: None,
    }
}

#[test]
pub(super) fn a_folder_of_the_users_is_updated_beside_it_and_other_installs_are_left_alone() {
    let home = tempfile::tempdir().unwrap();
    let state = quiet_state(home.path());
    let root = tempfile::tempdir().unwrap();
    let exe = format!("llama-server{}", std::env::consts::EXE_SUFFIX);
    let bin = root.path().join("llama.cpp").join("b12823").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join(&exe), "mine").unwrap();
    assert_eq!(
        route(&state, &custom(&bin.join(&exe))),
        Route::Beside(root.path().join("llama.cpp"))
    );
    // A package manager's install is its own to upgrade.
    let scoop = root.path().join("scoop/apps/llama.cpp/current");
    std::fs::create_dir_all(&scoop).unwrap();
    std::fs::write(scoop.join(&exe), "scoop").unwrap();
    match route(&state, &custom(&scoop.join(&exe))) {
        Route::Unsupported(why) => assert!(why.contains("update llama.cpp"), "{why}"),
        other => panic!("{other:?}"),
    }
    // A llama-server that is not in a llama.cpp folder has nowhere to be updated into.
    let tools = root.path().join("mytools");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::write(tools.join(&exe), "x").unwrap();
    assert!(matches!(
        route(&state, &custom(&tools.join(&exe))),
        Route::Unsupported(_)
    ));
    // Imperium's own build, and one found on this machine, update under the data folder.
    assert_eq!(
        route(&state, &resolved(SOURCE_PACK, "linux-x64-cpu")),
        Route::Managed
    );
    assert_eq!(
        route(&state, &resolved(SOURCE_DETECTED, "linux-x64-cpu")),
        Route::Managed
    );
    // A custom path naming one of Imperium's own builds is not an outside folder.
    let own = state
        .data_dir()
        .join("runtimes/llama.cpp/b12180/imperium-runtime-llama.cpp-linux-x64-cpu/bin");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(own.join(&exe), "ours").unwrap();
    assert!(matches!(
        route(&state, &custom(&own.join(&exe))),
        Route::Unsupported(_)
    ));
}

/// The release asset of llama.cpp build `tag` for this machine's CPU build.
pub(super) fn host_asset(tag: &str) -> String {
    let platform = imperium_local::hardware::platform();
    let (os, arch) = platform.split_once('-').unwrap();
    match os {
        "windows" => format!("llama-{tag}-bin-win-cpu-{arch}.zip"),
        "macos" => format!("llama-{tag}-bin-macos-{arch}.tar.gz"),
        _ => format!("llama-{tag}-bin-ubuntu-{arch}.tar.gz"),
    }
}

pub(super) fn checked(tag: &str, digest: Option<&str>) -> Checked {
    Checked {
        checked_at: 1_700_000_000,
        release: serde_json::from_value(serde_json::json!({
            "tag_name": tag,
            "assets": [{
                "name": host_asset(tag),
                "url": format!("{GITHUB_API}/repos/ggml-org/llama.cpp/releases/assets/7"),
                "size": 42_000_000,
                "digest": digest,
            }],
        }))
        .unwrap(),
    }
}

#[test]
pub(super) fn the_last_check_says_what_an_update_would_download_and_where_it_goes() {
    let home = tempfile::tempdir().unwrap();
    let state = quiet_state(home.path());
    let hardware = cpu_machine();
    let good = format!("sha256:{}", "a".repeat(64));
    // Imperium's own build, older than the latest release.
    let ours = resolved(SOURCE_PACK, "linux-x64-cpu");
    let found = describe(
        &state,
        &ours,
        Some(12180),
        &hardware,
        Some(&checked("b12900", Some(&good))),
        true,
    );
    assert!(found.available, "{found:?}");
    assert_eq!(found.latest.as_deref(), Some("b12900"));
    assert_eq!(found.current.as_deref(), Some("b12180"));
    assert_eq!(found.target, "managed");
    assert_eq!(found.bytes, Some(42_000_000));
    assert_eq!(found.source, "github.com/ggml-org/llama.cpp");
    assert!(found.target_dir.unwrap().ends_with("b12900"));
    // Up to date: nothing is offered, and it says so.
    let same = describe(
        &state,
        &ours,
        Some(12900),
        &hardware,
        Some(&checked("b12900", Some(&good))),
        true,
    );
    assert!(!same.available);
    assert!(same.message.unwrap().contains("up to date"));
    // A release whose asset has no digest cannot be verified, so it is not offered.
    let unsigned = describe(
        &state,
        &ours,
        Some(12180),
        &hardware,
        Some(&checked("b12900", None)),
        true,
    );
    assert!(!unsigned.available);
    assert!(unsigned.message.unwrap().contains("SHA-256"));
    // Before the first check, or with checking off, nothing is claimed.
    let none = describe(&state, &ours, Some(12180), &hardware, None, false);
    assert!(!none.available);
    assert!(none.message.unwrap().contains("check_updates"));
    // An update for the user's own folder says where its new folder would be.
    let root = tempfile::tempdir().unwrap();
    let exe = format!("llama-server{}", std::env::consts::EXE_SUFFIX);
    let bin = root.path().join("llama.cpp").join("b12823").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join(&exe), "mine").unwrap();
    let beside = describe(
        &state,
        &custom(&bin.join(&exe)),
        Some(12823),
        &hardware,
        Some(&checked("b12900", Some(&good))),
        true,
    );
    assert!(beside.available, "{beside:?}");
    assert_eq!(beside.target, "beside");
    assert_eq!(
        Path::new(&beside.target_dir.unwrap()),
        root.path().join("llama.cpp").join("b12900")
    );
}

#[test]
pub(super) fn a_managed_build_newer_than_the_pinned_one_is_not_shown_as_outdated() {
    let home = tempfile::tempdir().unwrap();
    let state = quiet_state(home.path());
    let pinned = pinned_build().unwrap();
    let build = |number: u64| {
        let dir = state.data_dir().join(format!(
            "runtimes/llama.cpp/b{number}/imperium-runtime-llama.cpp-linux-x64-cpu/bin"
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let server = dir.join(format!("llama-server{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&server, "x").unwrap();
        Resolved {
            source: SOURCE_PACK,
            pack: "linux-x64-cpu".into(),
            server,
            check: None,
        }
    };
    // An update's build is newer than the pin: nothing to say about it.
    assert!(offer(&state, &build(pinned + 100), None, true).2.is_none());
    assert!(offer(&state, &build(pinned), None, true).2.is_none());
    // An earlier one is offered the update.
    let offered = offer(&state, &build(pinned - 1), None, true).2.unwrap();
    assert_eq!(offered.action, "managed");
    assert!(offered.message.contains("Update"), "{}", offered.message);
}

#[test]
pub(super) fn only_the_last_lines_of_output_are_kept() {
    let text = (0..50).map(|n| format!("line {n}\n")).collect::<String>();
    let kept = tail(&text, 3);
    assert_eq!(kept, "line 47\nline 48\nline 49");
    assert_eq!(tail("\n\n", 3), "");
}

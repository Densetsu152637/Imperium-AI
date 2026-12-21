use super::*;

pub(super) fn fake_release() -> Release {
    let assets: Vec<serde_json::Value> = NAMES
        .iter()
        .enumerate()
        .map(|(id, name)| {
            serde_json::json!({
                "name": name,
                "url": format!("https://api.github.com/repos/ggml-org/llama.cpp/releases/assets/{id}"),
                "size": 100 + id,
                "digest": format!("sha256:{}", "a".repeat(64)),
                "browser_download_url": format!("https://github.com/x/{name}"),
            })
        })
        .collect();
    serde_json::from_value(serde_json::json!({ "tag_name": REF, "assets": assets })).unwrap()
}

pub(super) fn names(selection: Option<Selection>) -> Vec<String> {
    selection
        .map(|selection| {
            selection
                .assets
                .into_iter()
                .map(|asset| asset.name)
                .collect()
        })
        .unwrap_or_default()
}

#[test]
pub(super) fn each_platform_and_backend_gets_its_build_and_cuda_runtime() {
    let release = fake_release();
    let cases: &[(&str, &[&str])] = &[
        (
            "windows-x64-cuda13",
            &[
                "llama-b12180-bin-win-cuda-13.5-x64.zip",
                "cudart-llama-bin-win-cuda-13.5-x64.zip",
            ],
        ),
        (
            "windows-x64-cuda12",
            &[
                "llama-b12180-bin-win-cuda-12.4-x64.zip",
                "cudart-llama-bin-win-cuda-12.4-x64.zip",
            ],
        ),
        (
            "windows-arm64-cuda13",
            &[
                "llama-b12180-bin-win-cuda-13.5-arm64.zip",
                "cudart-llama-bin-win-cuda-13.5-arm64.zip",
            ],
        ),
        (
            "windows-x64-vulkan",
            &["llama-b12180-bin-win-vulkan-x64.zip"],
        ),
        ("windows-x64-cpu", &["llama-b12180-bin-win-cpu-x64.zip"]),
        ("windows-arm64-cpu", &["llama-b12180-bin-win-cpu-arm64.zip"]),
        (
            "linux-x64-cuda13",
            &[
                "llama-b12180-bin-ubuntu-cuda-13.5-x64.tar.gz",
                "cudart-llama-b12180-bin-ubuntu-cuda-13.5-x64.tar.gz",
            ],
        ),
        (
            "linux-x64-cuda12",
            &[
                "llama-b12180-bin-ubuntu-cuda-12.8-x64.tar.gz",
                "cudart-llama-b12180-bin-ubuntu-cuda-12.8-x64.tar.gz",
            ],
        ),
        (
            "linux-x64-vulkan",
            &["llama-b12180-bin-ubuntu-vulkan-x64.tar.gz"],
        ),
        (
            "linux-x64-rocm",
            &["llama-b12180-bin-ubuntu-rocm-10.0-x64.tar.gz"],
        ),
        ("linux-x64-cpu", &["llama-b12180-bin-ubuntu-x64.tar.gz"]),
        ("linux-arm64-cpu", &["llama-b12180-bin-ubuntu-arm64.tar.gz"]),
        (
            "macos-arm64-metal",
            &["llama-b12180-bin-macos-arm64.tar.gz"],
        ),
        ("macos-arm64-cpu", &["llama-b12180-bin-macos-arm64.tar.gz"]),
        ("macos-x64-cpu", &["llama-b12180-bin-macos-x64.tar.gz"]),
    ];
    for (pack, expected) in cases {
        assert_eq!(names(select(&release, pack)), *expected, "{pack}");
    }
    for missing in [
        "linux-arm64-cuda12",
        "linux-arm64-vulkan",
        "macos-x64-metal",
        "windows-x64-metal",
        "windows-x64-rocm",
    ] {
        assert_eq!(select(&release, missing), None, "{missing}");
    }
}

#[test]
pub(super) fn digests_must_be_sha256() {
    let mut asset = fake_release().assets.remove(0);
    assert_eq!(expected_sha256(&asset).unwrap(), "a".repeat(64));
    asset.digest = Some(format!("sha256:{}", "A".repeat(64)));
    assert_eq!(expected_sha256(&asset).unwrap(), "a".repeat(64));
    for bad in [
        None,
        Some("md5:abc".to_string()),
        Some("sha256:xyz".to_string()),
    ] {
        asset.digest = bad;
        assert!(matches!(
            expected_sha256(&asset),
            Err(InstallError::NoDigest(_))
        ));
    }
}

pub(super) fn gpu_machine() -> Hardware {
    Hardware {
        gpus: vec![Gpu {
            name: "NVIDIA GeForce RTX 5080".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 16 << 30,
            vram_free_bytes: 12 << 30,
            driver: Some("581.57".into()),
        }],
        ram_total_bytes: 64 << 30,
        ram_available_bytes: 32 << 30,
        cpu_cores: 16,
        unified_memory: false,
        overridden: false,
        vram_overridden: false,
    }
}

pub(super) fn checked(runs: bool, gpu_visible: Option<bool>) -> RuntimeCheck {
    RuntimeCheck {
        runs,
        version: None,
        devices: Vec::new(),
        gpu_visible,
        problem: (!runs).then(|| "missing DLL".to_string()),
        summary: String::new(),
    }
}

#[test]
pub(super) fn found_servers_that_see_the_gpu_come_first() {
    let machine = gpu_machine();
    let found = vec![
        (PathBuf::from("a"), checked(true, Some(false))),
        (PathBuf::from("b"), checked(true, None)),
        (PathBuf::from("c"), checked(true, Some(true))),
        (PathBuf::from("d"), checked(true, Some(true))),
    ];
    assert_eq!(best_found(&found, &machine), Some(2));
    assert_eq!(best_found(&found[..2], &machine), Some(1));
    assert_eq!(best_found(&found[..1], &machine), Some(0));
    assert_eq!(best_found(&[], &machine), None);
}

pub(super) fn on(device: &str, version: Option<&str>) -> RuntimeCheck {
    RuntimeCheck {
        devices: vec![runtime_check::Device {
            id: device.into(),
            description: "GPU".into(),
        }],
        version: version.map(str::to_string),
        ..checked(true, Some(true))
    }
}

pub(super) fn cpu_version(version: &str) -> RuntimeCheck {
    RuntimeCheck {
        version: Some(version.into()),
        ..checked(true, Some(false))
    }
}

#[test]
pub(super) fn a_build_on_the_gpu_backend_of_the_machine_wins_then_the_newest() {
    let machine = gpu_machine();
    let found = vec![
        (PathBuf::from("cpu"), checked(true, Some(false))),
        (
            PathBuf::from("vulkan"),
            on("Vulkan0", Some("version: 9000 (a)")),
        ),
        (
            PathBuf::from("old-cuda"),
            on("CUDA0", Some("version: 6000 (b)")),
        ),
        (
            PathBuf::from("new-cuda"),
            on("CUDA0", Some("version: 7000 (c)")),
        ),
    ];
    assert_eq!(
        best_found(&found, &machine),
        // macOS has no CUDA build, so any GPU ranks alike there and the newest wins.
        Some(if machine.backend_chain()[0].starts_with("cuda") {
            3
        } else {
            1
        }),
        "CUDA over Vulkan, newest first"
    );
    assert_eq!(
        best_found(&found[..2], &machine),
        Some(1),
        "any GPU over the CPU"
    );
    let mut no_gpu = machine.clone();
    no_gpu.gpus.clear();
    let cpu = vec![
        (PathBuf::from("old"), cpu_version("version: 5000 (x)")),
        (PathBuf::from("new"), cpu_version("version: b8000 (y)")),
    ];
    assert_eq!(best_found(&cpu, &no_gpu), Some(1));
}

#[test]
pub(super) fn build_numbers_are_read_from_versions_and_refs() {
    assert_eq!(build_number(Some("version: 6000 (58670d1)")), Some(6000));
    assert_eq!(build_number(Some("version: b12180 (x)")), Some(12180));
    assert_eq!(build_number(Some("built with MSVC")), None);
    assert_eq!(build_number(None), None);
    assert_eq!(ref_build("b12180"), Some(12180));
    assert_eq!(ref_build("master"), None);
    assert_eq!(pinned_build(), ref_build(llama_cpp_ref()));
}

/// A fake `llama-server` that records that it ran.
#[cfg(unix)]
pub(super) fn marker_server(dir: &Path, marker: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let server = dir.join("llama-server");
    std::fs::write(
        &server,
        format!(
            "#!/bin/sh
echo ran >> '{}'
echo 'version: 6000 (abc)'
",
            marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o755)).unwrap();
    server
}

#[cfg(unix)]
#[tokio::test]
pub(super) async fn an_unverified_download_is_listed_never_run_until_adopted() {
    let home = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let marker = home.path().join("ran.marker");
    let server = marker_server(&home.path().join("Downloads/llama-b99999"), &marker);
    let hardware = Hardware {
        gpus: Vec::new(),
        ram_total_bytes: 8 << 30,
        ram_available_bytes: 4 << 30,
        cpu_cores: 4,
        unified_memory: false,
        overridden: false,
        vram_overridden: false,
    };
    let listed = runtime_check::find_unverified(Some(home.path()));
    assert_eq!(listed, std::slice::from_ref(&server));
    let mut settings = llama_settings();
    let resolved = resolve(
        &settings,
        &Roots::user_only(data.path()),
        &hardware,
        Some(home.path()),
    )
    .await;
    assert_ne!(resolved.server, server);
    assert!(!marker.exists(), "an unverified download was run");
    settings.custom_path = Some(server.clone());
    let adopted = resolve(
        &settings,
        &Roots::user_only(data.path()),
        &hardware,
        Some(home.path()),
    )
    .await;
    assert_eq!(adopted.source, SOURCE_CUSTOM);
    assert_eq!(adopted.server, server);
    assert!(runtime_check::check(&adopted.server, &hardware).await.runs);
    assert!(marker.exists());
}

pub(super) fn llama_settings() -> LlamaCppSettings {
    imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
        .settings()
        .unwrap()
        .runtime
        .llamacpp
}

/// [`server_path`] with only the user's folder `data`.
pub(super) fn server_for(
    custom: Option<&Path>,
    backend: &str,
    data: &Path,
    hardware: &Hardware,
) -> (String, PathBuf) {
    let mut settings = llama_settings();
    settings.custom_path = custom.map(Path::to_path_buf);
    settings.backend = backend.to_string();
    server_path(&settings, &Roots::user_only(data), hardware)
}

/// Installs an empty `llama-server` for `pack` of `release` under `root`.
pub(super) fn fake_build(root: &Path, release: &str, pack: &str) -> PathBuf {
    let server = server_in(&pack_dir_in(root, release, pack));
    std::fs::create_dir_all(server.parent().unwrap()).unwrap();
    std::fs::write(&server, "").unwrap();
    server
}

#[test]
pub(super) fn the_machine_wide_build_is_read_before_the_users() {
    let shared = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    let machine = gpu_machine();
    let packs = packs_for("auto", &machine);
    let roots = Roots {
        shared: Some(shared.path().to_path_buf()),
        shared_trusted: true,
        user: user.path().to_path_buf(),
    };
    let pinned = llama_cpp_ref();
    // Only the user's build: it is used (a user who declined elevation keeps working).
    let mine = fake_build(user.path(), pinned, &packs[0]);
    let found = installed_server(&packs, &roots, false).unwrap();
    assert_eq!(
        (found.server.as_path(), found.shared),
        (mine.as_path(), false)
    );
    // The same release machine-wide: the machine-wide build wins, and the user's copy is
    // left where it is.
    let machine_wide = fake_build(shared.path(), pinned, &packs[0]);
    let found = installed_server(&packs, &roots, false).unwrap();
    assert_eq!(
        (found.server.as_path(), found.shared),
        (machine_wide.as_path(), true)
    );
    assert!(mine.is_file());
    assert_eq!(roots.installed_ref(&found.server).as_deref(), Some(pinned));
    let settings = llama_settings();
    assert_eq!(server_path(&settings, &roots, &machine).1, machine_wide);
}

/// F6: one shared install serves every account. The machine-wide build wins over any of the
/// user's own (a newer release, a better build, a planted `b99999`), unless the user chose
/// their own in settings (`prefer_user_build`).
#[test]
pub(super) fn the_machine_wide_build_wins_unless_the_user_prefers_their_own() {
    let shared = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    // Unified memory gives a chain of two packs (metal, cpu) on every platform; `auto` on a
    // discrete GPU yields one on macOS.
    let machine = Hardware {
        unified_memory: true,
        ..gpu_machine()
    };
    let packs = packs_for("auto", &machine);
    assert!(packs.len() > 1, "{packs:?}");
    let roots = Roots {
        shared: Some(shared.path().to_path_buf()),
        shared_trusted: true,
        user: user.path().to_path_buf(),
    };
    let last = packs.last().unwrap();
    let machine_wide = fake_build(shared.path(), "b1", last);
    activate(shared.path(), "b1").unwrap();
    fake_build(user.path(), "b1", &packs[0]);
    let newer = fake_build(user.path(), "b99999", &packs[0]);
    activate(user.path(), "b99999").unwrap();
    assert_eq!(
        installed_server(&packs, &roots, false).unwrap().server,
        machine_wide
    );
    let mut settings = llama_settings();
    assert_eq!(server_path(&settings, &roots, &machine).1, machine_wide);
    // The user's explicit choice.
    assert_eq!(
        installed_server(&packs, &roots, true).unwrap().server,
        newer
    );
    settings.prefer_user_build = true;
    assert_eq!(server_path(&settings, &roots, &machine).1, newer);
    // Preferring their own with none installed still uses the machine-wide build.
    let empty = tempfile::tempdir().unwrap();
    let roots = Roots {
        user: empty.path().to_path_buf(),
        ..roots
    };
    assert_eq!(
        installed_server(&packs, &roots, true).unwrap().server,
        machine_wide
    );
}

/// F5: a machine-wide folder that is not administrators-only is never run from.
#[test]
pub(super) fn an_untrusted_machine_folder_is_not_read() {
    let shared = tempfile::tempdir().unwrap();
    let user = tempfile::tempdir().unwrap();
    let machine = gpu_machine();
    let packs = packs_for("auto", &machine);
    fake_build(shared.path(), llama_cpp_ref(), &packs[0]);
    let roots = Roots {
        shared: Some(shared.path().to_path_buf()),
        shared_trusted: false,
        user: user.path().to_path_buf(),
    };
    assert_eq!(installed_server(&packs, &roots, false), None);
    let mine = fake_build(user.path(), llama_cpp_ref(), &packs[0]);
    assert_eq!(
        installed_server(&packs, &roots, false).unwrap().server,
        mine
    );
}

#[test]
pub(super) fn without_a_machine_folder_only_the_users_builds_are_read() {
    let user = tempfile::tempdir().unwrap();
    let machine = gpu_machine();
    let packs = packs_for("auto", &machine);
    assert_eq!(
        installed_server(&packs, &Roots::user_only(user.path()), false),
        None
    );
    let roots = Roots {
        shared: Some(user.path().join("no-such-folder")),
        shared_trusted: true,
        user: user.path().to_path_buf(),
    };
    let mine = fake_build(user.path(), llama_cpp_ref(), &packs[0]);
    let found = installed_server(&packs, &roots, false).unwrap();
    assert_eq!((found.server, found.shared), (mine, false));
}

pub(super) fn resolved(
    source: &'static str,
    server: PathBuf,
    check: Option<RuntimeCheck>,
) -> Resolved {
    Resolved {
        source,
        pack: "windows-x64-cuda13".into(),
        server,
        check,
    }
}

#[test]
pub(super) fn auto_install_runs_when_nothing_usable_is_there_or_only_the_cpu_is_used() {
    let dir = tempfile::tempdir().unwrap();
    let present = dir.path().join("llama-server");
    std::fs::write(&present, "").unwrap();
    let missing = dir.path().join("none");
    let machine = gpu_machine();
    let settings = llama_settings();
    assert!(settings.auto_install, "on by default");
    let decide = |resolved: &Resolved, release: Option<&str>, tried: bool| {
        auto_install(&settings, resolved, release, &machine, tried)
    };
    let nothing = resolved(SOURCE_PACK, missing.clone(), None);
    assert_eq!(decide(&nothing, None, false), AutoInstall::Missing);
    assert_eq!(
        decide(&nothing, None, true),
        AutoInstall::Keep,
        "tried once"
    );
    let cpu_found = resolved(
        SOURCE_DETECTED,
        present.clone(),
        Some(checked(true, Some(false))),
    );
    // llama.cpp has no GPU build for an NVIDIA GPU on macOS.
    let gpu_build = !pack_for("auto", &machine).ends_with("-cpu");
    assert_eq!(
        decide(&cpu_found, None, false),
        if gpu_build {
            AutoInstall::CpuOnly
        } else {
            AutoInstall::Keep
        }
    );
    let gpu_found = resolved(
        SOURCE_DETECTED,
        present.clone(),
        Some(checked(true, Some(true))),
    );
    assert_eq!(decide(&gpu_found, None, false), AutoInstall::Keep);
    let custom = resolved(SOURCE_CUSTOM, missing.clone(), None);
    assert_eq!(
        decide(&custom, None, false),
        AutoInstall::Keep,
        "never over a custom path"
    );
    let installed = resolved(SOURCE_PACK, present.clone(), None);
    assert_eq!(
        decide(&installed, Some(llama_cpp_ref()), false),
        AutoInstall::Keep
    );
    assert_eq!(decide(&installed, Some("b1"), false), AutoInstall::Outdated);
    // A CPU build found on a machine without a GPU is what it should use.
    let mut no_gpu = machine.clone();
    no_gpu.gpus.clear();
    assert_eq!(
        auto_install(&settings, &cpu_found, None, &no_gpu, false),
        AutoInstall::Keep
    );
    let off = LlamaCppSettings {
        auto_install: false,
        ..settings.clone()
    };
    assert_eq!(
        auto_install(&off, &nothing, None, &machine, false),
        AutoInstall::Keep
    );
    let cpu_backend = LlamaCppSettings {
        backend: "cpu".into(),
        ..settings.clone()
    };
    assert_eq!(
        auto_install(&cpu_backend, &cpu_found, None, &machine, false),
        AutoInstall::Keep
    );
}

#[test]
pub(super) fn one_earlier_release_is_kept_until_the_pinned_one_has_loaded_a_model() {
    let installed: Vec<String> = ["b13000", "b12180", "b11000", "b10000", "b9000"]
        .map(String::from)
        .to_vec();
    assert_eq!(
        refs_to_remove(&installed, "b12180", false),
        ["b10000", "b9000"]
    );
    assert_eq!(
        refs_to_remove(&installed, "b12180", true),
        ["b11000", "b10000", "b9000"]
    );
    assert!(refs_to_remove(&installed[..2], "b12180", true).is_empty());
}

#[test]
pub(super) fn an_earlier_release_is_used_until_the_pinned_one_is_installed() {
    let data = tempfile::tempdir().unwrap();
    let machine = gpu_machine();
    let packs = packs_for("auto", &machine);
    let old = releases_root(data.path())
        .join("b1")
        .join(archive_name(&packs[0]));
    let old_server = server_in(&old);
    std::fs::create_dir_all(old_server.parent().unwrap()).unwrap();
    std::fs::write(&old_server, "").unwrap();
    let (pack, server) = server_for(None, "auto", data.path(), &machine);
    assert_eq!((pack.as_str(), &server), (packs[0].as_str(), &old_server));
    assert_eq!(installed_ref(data.path(), &server).as_deref(), Some("b1"));
    let new_server = server_in(&pack_dir(data.path(), &packs[0]));
    std::fs::create_dir_all(new_server.parent().unwrap()).unwrap();
    std::fs::write(&new_server, "").unwrap();
    let (_, server) = server_for(None, "auto", data.path(), &machine);
    assert_eq!(server, new_server);
    remove_earlier_releases(data.path(), false);
    assert!(
        old_server.is_file(),
        "kept until the new build has loaded a model"
    );
    remove_earlier_releases(data.path(), true);
    assert!(!old_server.exists());
}

#[test]
pub(super) fn a_build_without_the_flags_imperium_passes_is_rolled_back() {
    let machine = gpu_machine();
    let good = checked(true, Some(true));
    let pack = "windows-x64-cuda13";
    assert_eq!(
        install_verdict(pack, &good, Some(&[]), &machine),
        Verdict::Good
    );
    let lacking = install_verdict(pack, &good, Some(&["--kv-unified-per-slot"]), &machine);
    assert!(
        matches!(&lacking, Verdict::Broken(why) if why.contains("--kv-unified-per-slot")),
        "{lacking:?}"
    );
    assert_eq!(
        install_verdict(pack, &good, None, &machine),
        Verdict::Good,
        "help unreadable: judged by the probe alone"
    );
}

#[test]
pub(super) fn verdicts_need_the_gpu_unless_the_build_is_for_the_cpu() {
    let machine = gpu_machine();
    let pack = "windows-x64-cuda13";
    assert_eq!(
        verdict(pack, &checked(true, Some(true)), &machine),
        Verdict::Good
    );
    assert_eq!(verdict(pack, &checked(true, None), &machine), Verdict::Good);
    assert!(matches!(
        verdict(pack, &checked(true, Some(false)), &machine),
        Verdict::NoGpu(_)
    ));
    assert!(matches!(
        verdict(pack, &checked(false, None), &machine),
        Verdict::Broken(_)
    ));
    assert_eq!(
        verdict("windows-x64-cpu", &checked(true, Some(false)), &machine),
        Verdict::Good
    );
    let mut no_gpu = machine;
    no_gpu.gpus.clear();
    assert_eq!(
        verdict(pack, &checked(true, Some(false)), &no_gpu),
        Verdict::Good
    );
}

#[test]
pub(super) fn installed_builds_are_used_in_fallback_order() {
    let data = tempfile::tempdir().unwrap();
    let machine = gpu_machine();
    let packs = packs_for("auto", &machine);
    let (pack, server) = server_for(None, "auto", data.path(), &machine);
    assert_eq!(pack, packs[0]);
    assert!(!server.is_file());
    // Only the last build of the list (the CPU one) is installed: it is the one used.
    let last = packs.last().unwrap().clone();
    let installed = server_in(&pack_dir(data.path(), &last));
    std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
    std::fs::write(&installed, "binary").unwrap();
    assert_eq!(
        server_for(None, "auto", data.path(), &machine),
        (last, installed)
    );
    let custom = Path::new("/opt/llama-server");
    assert_eq!(
        server_for(Some(custom), "auto", data.path(), &machine).0,
        "custom"
    );
}

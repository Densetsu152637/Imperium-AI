use super::*;

pub(super) fn exe() -> String {
    format!("llama-server{}", std::env::consts::EXE_SUFFIX)
}

/// An archive holding `files` (name, contents), zipped or tarred by `name`'s extension.
pub(super) fn archive(name: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    if name.ends_with(".zip") {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (path, contents) in files {
            zip.start_file(*path, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(contents).unwrap();
        }
        zip.finish().unwrap().into_inner()
    } else {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (path, contents) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(contents.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, path, *contents).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }
}

/// A GitHub-like server for one release `tag`: its listing at the `latest` path and the
/// assets at the addresses the official API uses. `files` are (name, bytes, digest); a
/// digest of `None` is the real one. Returns the server's address and the release.
pub(super) async fn serve(
    tag: &str,
    files: Vec<(String, Vec<u8>, Option<String>)>,
) -> (String, Release) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut app = Router::new();
    let mut assets = Vec::new();
    for (id, (name, body, digest)) in files.into_iter().enumerate() {
        let address = format!("{url}/repos/ggml-org/llama.cpp/releases/assets/{}", id + 1);
        assets.push(serde_json::json!({
            "name": name,
            "url": address,
            "size": body.len(),
            "digest": digest.unwrap_or_else(|| format!("sha256:{}", hex(&Sha256::digest(&body)))),
        }));
        app = app.route(
            &format!("/repos/ggml-org/llama.cpp/releases/assets/{}", id + 1),
            get(move || async move { body }),
        );
    }
    let listing = serde_json::json!({ "tag_name": tag, "assets": assets });
    let text = listing.to_string();
    app = app.route(
        "/repos/ggml-org/llama.cpp/releases/latest",
        get(move || async move { text }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await });
    let mut release: Release = serde_json::from_value(listing).unwrap();
    release.api = url.clone();
    (url, release)
}

pub(super) fn accept_all(_: String, _: PathBuf) -> Pin<Box<dyn Future<Output = Verdict> + Send>> {
    Box::pin(async { Verdict::Good })
}

pub(super) fn cpu_zip(tag: &str) -> String {
    format!("llama-{tag}-bin-win-cpu-x64.zip")
}

/// A server for `tag`'s Windows CPU build whose `llama-server` holds `marker`.
pub(super) async fn serve_cpu(tag: &str, marker: &str) -> (String, Release) {
    let name = cpu_zip(tag);
    let exe = exe();
    let body = archive(&name, &[(&exe, marker.as_bytes())]);
    serve(tag, vec![(name, body, None)]).await
}

pub(super) fn cpu() -> Vec<String> {
    vec!["windows-x64-cpu".to_string()]
}

#[tokio::test]
pub(super) async fn the_latest_release_is_read_and_planned_for_this_machine() {
    let cuda = "llama-b12900-bin-win-cuda-13.5-x64.zip";
    let cudart = "cudart-llama-bin-win-cuda-13.5-x64.zip";
    let vulkan = "llama-b12900-bin-win-vulkan-x64.zip";
    let (url, _) = serve(
        "b12900",
        vec![
            (cuda.into(), vec![1; 300], None),
            (cudart.into(), vec![2; 100], None),
            (vulkan.into(), vec![3; 50], None),
            ("llama-b12900-ui.tar.gz".into(), vec![4; 10], None),
        ],
    )
    .await;
    let release = fetch_latest(&reqwest::Client::new(), &url).await.unwrap();
    assert_eq!(release.tag_name, "b12900");
    assert_eq!(release.assets.len(), 4);
    let packs = [
        "windows-x64-cuda13",
        "windows-x64-vulkan",
        "windows-x64-cpu",
    ]
    .map(String::from)
    .to_vec();
    let plan = plan(&release, &packs, &url).unwrap();
    assert_eq!(plan.release, "b12900");
    assert_eq!(plan.pack, "windows-x64-cuda13");
    assert_eq!(plan.bytes, 400, "the CUDA build and its runtime libraries");
    assert_eq!(plan.assets, [cuda, cudart]);
    // Without the CUDA build in the list, the first pack that has a build is the plan.
    let plan = super::plan(&release, &packs[1..], &url).unwrap();
    assert_eq!(plan.pack, "windows-x64-vulkan");
    let none = ["windows-x64-rocm".to_string()];
    assert!(matches!(
        super::plan(&release, &none, &url),
        Err(InstallError::NoBuild { .. })
    ));
}

#[tokio::test]
pub(super) async fn a_release_that_is_not_a_plain_build_is_refused() {
    let (url, _) = serve("../../evil", vec![]).await;
    let error = fetch_latest(&reqwest::Client::new(), &url)
        .await
        .unwrap_err();
    assert!(matches!(error, InstallError::Release(..)), "{error}");
    for tag in ["b+5", "b", "12180", "b12180/x", ""] {
        assert!(!valid_ref(tag), "{tag}");
    }
    assert!(valid_ref("b12900"));
}

#[tokio::test]
pub(super) async fn assets_without_a_digest_or_from_elsewhere_are_not_planned() {
    let (url, mut release) = serve_cpu("b12900", "x").await;
    assert!(plan(&release, &cpu(), &url).is_ok());
    let mut unsigned = release.clone();
    unsigned.assets[0].digest = None;
    assert!(matches!(
        plan(&unsigned, &cpu(), &url),
        Err(InstallError::NoDigest(_))
    ));
    let mut weak = release.clone();
    weak.assets[0].digest = Some(format!("sha1:{}", "a".repeat(40)));
    assert!(matches!(
        plan(&weak, &cpu(), &url),
        Err(InstallError::NoDigest(_))
    ));
    // Only the official API's asset addresses are used, never a link a release names.
    release.assets[0].url = "https://evil.example/llama.zip".into();
    assert!(matches!(
        plan(&release, &cpu(), &url),
        Err(InstallError::Download(..))
    ));
    release.assets[0].url = format!("{url}/repos/other/repo/releases/assets/1");
    assert!(matches!(
        plan(&release, &cpu(), &url),
        Err(InstallError::Download(..))
    ));
    // And a file name is a plain name.
    let (url, mut release) = serve_cpu("b12900", "x").await;
    release.assets[0].name = "../llama-b12900-bin-win-cpu-x64.zip".into();
    assert!(plan(&release, &cpu(), &url).is_err());
}

#[test]
pub(super) fn checks_are_made_at_most_once_a_day_and_cached() {
    let data = tempfile::tempdir().unwrap();
    assert!(read_cache(data.path()).is_none());
    assert!(due(None, 1_000));
    let checked = Checked {
        checked_at: 1_000,
        release: serde_json::from_value(serde_json::json!({
            "tag_name": "b12900", "assets": []
        }))
        .unwrap(),
    };
    write_cache(data.path(), &checked).unwrap();
    let read = read_cache(data.path()).unwrap();
    assert_eq!(read.checked_at, 1_000);
    assert_eq!(read.release.tag_name, "b12900");
    assert!(!due(Some(&read), 1_000 + CHECK_INTERVAL_S - 1));
    assert!(due(Some(&read), 1_000 + CHECK_INTERVAL_S));
    // A clock that went back does not make a check due.
    assert!(!due(Some(&read), 10));
    // A cache naming something that is not a build is not trusted.
    std::fs::write(
        cache_path(data.path()),
        r#"{"checked_at":1,"release":{"tag_name":"../x","assets":[]}}"#,
    )
    .unwrap();
    assert!(read_cache(data.path()).is_none());
}

#[test]
pub(super) fn newer_builds_are_told_from_older_ones_and_unknown_ones() {
    assert!(newer("b12900", Some(12823)));
    assert!(!newer("b12823", Some(12823)));
    assert!(!newer("b12000", Some(12823)));
    assert!(!newer("b12900", None));
    assert!(!newer("latest", Some(1)));
}

#[test]
pub(super) fn a_gpu_machine_updates_to_a_gpu_build_only() {
    let machine = |gpus| Hardware {
        gpus,
        ram_total_bytes: 16 << 30,
        ram_available_bytes: 8 << 30,
        cpu_cores: 8,
        unified_memory: false,
        overridden: false,
        vram_overridden: false,
    };
    if cfg!(target_os = "macos") {
        // Apple builds are Metal or CPU, chosen by the memory model, not by a GPU list.
        return;
    }
    let none = update_packs("cpu", &machine(Vec::new()));
    assert!(none.iter().all(|pack| pack.ends_with("-cpu")), "{none:?}");
    let gpu = update_packs(
        "auto",
        &machine(vec![crate::hardware::Gpu {
            name: "RTX".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 12 << 30,
            vram_free_bytes: 12 << 30,
            driver: Some("581.57".into()),
        }]),
    );
    assert!(!gpu.is_empty());
    assert!(gpu.iter().all(|pack| !pack.ends_with("-cpu")), "{gpu:?}");
}

#[test]
pub(super) fn a_sibling_folder_is_found_beside_the_users_llama_cpp_folder() {
    let new = |path: &str| {
        beside(Path::new(path), "b12900").map(|folder| folder.to_string_lossy().replace('\\', "/"))
    };
    assert_eq!(
        new("D:/AI-Models/llama.cpp/b12823/bin/llama-server.exe").unwrap(),
        "D:/AI-Models/llama.cpp/b12900"
    );
    assert_eq!(
        new("/opt/llama/b12823/llama-server").unwrap(),
        "/opt/llama/b12900"
    );
    assert_eq!(
        new("/home/me/Downloads/llama-b9000-bin-ubuntu-x64/llama-server").unwrap(),
        "/home/me/Downloads/b12900"
    );
    // Not a llama.cpp folder: nothing is guessed (a system folder is never a container).
    assert!(new("/usr/bin/llama-server").is_err());
    assert!(new("/usr/local/bin/llama-server").is_err());
    assert!(new("llama-server").is_err());
    assert!(beside(Path::new("/opt/llama/b1/llama-server"), "../x").is_err());
}

/// Installs `release` under `data` as an earlier build did, and switches to it.
pub(super) async fn install_managed(data: &Path, tag: &str, marker: &str) -> PathBuf {
    let (_, release) = serve_cpu(tag, marker).await;
    let installed = install_first_working(
        &reqwest::Client::new(),
        &release,
        data,
        &cpu(),
        &accept_all,
        &|_, _, _| {},
    )
    .await
    .unwrap();
    assert_eq!(installed.release, tag);
    activate(data, tag).unwrap();
    installed.server
}

pub(super) fn hardware() -> Hardware {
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

#[tokio::test]
pub(super) async fn an_update_installs_beside_the_old_build_and_can_be_rolled_back() {
    let data = tempfile::tempdir().unwrap();
    let old = install_managed(data.path(), "b12180", "old").await;
    let machine = hardware();
    // The update is a newer release, installed next to the first and switched to.
    let new = install_managed(data.path(), "b12900", "new").await;
    assert_ne!(old, new);
    assert_eq!(
        std::fs::read(&old).unwrap(),
        b"old",
        "the old build is untouched"
    );
    assert_eq!(std::fs::read(&new).unwrap(), b"new");
    assert_eq!(installed_refs(data.path()), ["b12900", "b12180"]);
    let active = read_active(data.path()).unwrap();
    assert_eq!(active.release, "b12900");
    assert_eq!(active.previous.as_deref(), Some("b12180"));
    // New loads use the new build, though the pinned one is older.
    let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
        .settings()
        .unwrap();
    let used = |data: &Path| {
        server_path(
            &settings.runtime.llamacpp,
            &Roots::user_only(data),
            &machine,
        )
        .1
    };
    let fake = |release: &str| {
        // The pack the machine's chain names, in the release's folder.
        let pack = packs_for("auto", &machine)[0].clone();
        let dir = pack_dir_in(data.path(), release, &pack);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(crate::runtime::server_in(&dir), release).unwrap();
        crate::runtime::server_in(&dir)
    };
    let (new_server, old_server) = (fake("b12900"), fake("b12180"));
    assert_eq!(used(data.path()), new_server);
    // Rolling back switches to the old one and keeps the new one for going forward.
    use_build(data.path(), "b12180").unwrap();
    assert_eq!(used(data.path()), old_server);
    assert_eq!(
        read_active(data.path()).unwrap().previous.as_deref(),
        Some("b12900")
    );
    assert_eq!(installed_refs(data.path()), ["b12900", "b12180"]);
    // A build that is not installed, or not a build, is refused and nothing changes.
    assert!(use_build(data.path(), "b11111").is_err());
    assert!(use_build(data.path(), "../b12180").is_err());
    assert_eq!(read_active(data.path()).unwrap().release, "b12180");
}

#[tokio::test]
pub(super) async fn at_most_two_builds_are_kept() {
    let data = tempfile::tempdir().unwrap();
    install_managed(data.path(), "b12180", "a").await;
    install_managed(data.path(), "b12500", "b").await;
    install_managed(data.path(), "b12900", "c").await;
    assert_eq!(installed_refs(data.path()), ["b12900", "b12500"]);
    let active = read_active(data.path()).unwrap();
    assert_eq!(
        (active.release.as_str(), active.previous.as_deref()),
        ("b12900", Some("b12500"))
    );
    // Activating the same build again keeps the one kept before it.
    activate(data.path(), "b12900").unwrap();
    assert_eq!(
        read_active(data.path()).unwrap().previous.as_deref(),
        Some("b12500")
    );
}

#[tokio::test]
pub(super) async fn a_download_that_does_not_match_its_digest_leaves_the_builds_alone() {
    let data = tempfile::tempdir().unwrap();
    let old = install_managed(data.path(), "b12180", "old").await;
    let name = cpu_zip("b12900");
    let exe = exe();
    let (_, tampered) = serve(
        "b12900",
        vec![(
            name,
            archive(&cpu_zip("b12900"), &[(&exe, b"evil")]),
            Some(format!("sha256:{}", "0".repeat(64))),
        )],
    )
    .await;
    let error = install_first_working(
        &reqwest::Client::new(),
        &tampered,
        data.path(),
        &cpu(),
        &accept_all,
        &|_, _, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(error, InstallError::Checksum { .. }), "{error}");
    assert_eq!(installed_refs(data.path()), ["b12180"]);
    assert_eq!(read_active(data.path()).unwrap().release, "b12180");
    assert_eq!(std::fs::read(&old).unwrap(), b"old");
    assert!(!pack_dir_in(data.path(), "b12900", "windows-x64-cpu").exists());
    // The staging folder is gone too.
    assert!(!releases_root(data.path()).join("b12900").exists());
}

#[tokio::test]
pub(super) async fn a_build_that_fails_its_smoke_test_is_not_switched_to() {
    let data = tempfile::tempdir().unwrap();
    install_managed(data.path(), "b12180", "old").await;
    let (_, release) = serve_cpu("b12900", "new").await;
    let broken = |_: String, _: PathBuf| {
        Box::pin(async { Verdict::Broken("does not start".into()) })
            as Pin<Box<dyn Future<Output = Verdict> + Send>>
    };
    let error = install_first_working(
        &reqwest::Client::new(),
        &release,
        data.path(),
        &cpu(),
        &broken,
        &|_, _, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(error, InstallError::NothingWorks(_)), "{error}");
    assert_eq!(installed_refs(data.path()), ["b12180"]);
    assert_eq!(read_active(data.path()).unwrap().release, "b12180");
}

#[tokio::test]
pub(super) async fn updating_a_folder_of_the_users_installs_beside_it_and_never_touches_it() {
    let root = tempfile::tempdir().unwrap();
    let container = root.path().join("llama.cpp");
    let old_bin = container.join("b12823").join("bin");
    std::fs::create_dir_all(&old_bin).unwrap();
    let old_server = old_bin.join(exe());
    std::fs::write(&old_server, b"mine").unwrap();
    std::fs::write(old_bin.join("ggml-cuda.dll"), b"my dll").unwrap();
    let (_, release) = serve_cpu("b12900", "new").await;
    let http = reqwest::Client::new();

    assert_eq!(beside_container(&old_server).unwrap(), container);
    let place = Place::Beside(beside_container(&old_server).unwrap());
    let installed =
        install_first_working_at(&http, &release, &place, &cpu(), &accept_all, &|_, _, _| {})
            .await
            .unwrap();
    let new_server = container.join("b12900").join("bin").join(exe());
    assert_eq!(installed.server, new_server);
    assert_eq!(std::fs::read(&new_server).unwrap(), b"new");
    assert_eq!(std::fs::read(&old_server).unwrap(), b"mine");
    assert_eq!(
        std::fs::read(old_bin.join("ggml-cuda.dll")).unwrap(),
        b"my dll"
    );
    let mut names: Vec<String> = std::fs::read_dir(&container)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["b12823", "b12900"],
        "no staging folder is left behind"
    );

    // Doing it again never replaces the folder that is there.
    let error =
        install_first_working_at(&http, &release, &place, &cpu(), &accept_all, &|_, _, _| {})
            .await
            .unwrap_err();
    assert!(matches!(error, InstallError::Io(..)), "{error}");
    assert_eq!(std::fs::read(&new_server).unwrap(), b"new");
    assert_eq!(std::fs::read(&old_server).unwrap(), b"mine");
}

#[tokio::test]
pub(super) async fn a_failed_update_of_the_users_folder_leaves_only_what_was_there() {
    let root = tempfile::tempdir().unwrap();
    let container = root.path().join("llama.cpp");
    let old_bin = container.join("b12823").join("bin");
    std::fs::create_dir_all(&old_bin).unwrap();
    std::fs::write(old_bin.join(exe()), b"mine").unwrap();
    let (_, release) = serve_cpu("b12900", "new").await;
    let broken = |_: String, _: PathBuf| {
        Box::pin(async { Verdict::Broken("does not start".into()) })
            as Pin<Box<dyn Future<Output = Verdict> + Send>>
    };
    let error = install_first_working_at(
        &reqwest::Client::new(),
        &release,
        &Place::Beside(container.clone()),
        &cpu(),
        &broken,
        &|_, _, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(error, InstallError::NothingWorks(_)), "{error}");
    let names: Vec<_> = std::fs::read_dir(&container)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["b12823"]);
    assert_eq!(std::fs::read(old_bin.join(exe())).unwrap(), b"mine");
}

#[tokio::test]
pub(super) async fn an_archive_that_escapes_its_folder_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let container = root.path().join("llama.cpp");
    std::fs::create_dir_all(container.join("b12823")).unwrap();
    let name = cpu_zip("b12900");
    let exe = exe();
    // A zip whose entry climbs out of the folder it is unpacked in.
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for path in [exe.as_str(), "../../escaped.txt"] {
        zip.start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"payload").unwrap();
    }
    let body = zip.finish().unwrap().into_inner();
    let (_, release) = serve("b12900", vec![(name, body, None)]).await;
    let error = install_first_working_at(
        &reqwest::Client::new(),
        &release,
        &Place::Beside(container.clone()),
        &cpu(),
        &accept_all,
        &|_, _, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(error, InstallError::Io(..)), "{error}");
    assert!(!root.path().join("escaped.txt").exists());
    assert!(!container.join("escaped.txt").exists());
    assert!(!container.join("b12900").exists());
    let names: Vec<_> = std::fs::read_dir(&container)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["b12823"]);
}

#[tokio::test]
pub(super) async fn the_plan_lists_the_digests_the_download_is_checked_against() {
    let (url, release) = serve_cpu("b12900", "x").await;
    let planned = plan(&release, &cpu(), &url).unwrap();
    let digest = release.assets[0].digest.clone().unwrap();
    assert_eq!(
        planned.digests,
        [format!("{} {digest}", cpu_zip("b12900"))],
        "name and digest, as shown with the approval"
    );
}

#[tokio::test]
pub(super) async fn an_install_checks_where_each_asset_comes_from_whatever_planned_it() {
    // The install functions are called directly, with no plan: the origin is still checked
    // for each asset, before anything is fetched.
    let (url, release) = serve_cpu("b12900", "new").await;
    let http = reqwest::Client::new();
    let data = tempfile::tempdir().unwrap();
    let mut elsewhere = release.clone();
    elsewhere.assets[0].url = format!("{url}/anywhere/else/1");
    let error = install_first_working(
        &http,
        &elsewhere,
        data.path(),
        &cpu(),
        &accept_all,
        &|_, _, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(error, InstallError::Download(..)), "{error}");
    let mut named = release.clone();
    named.assets[0].name = "..%2Fllama-b12900-bin-win-cpu-x64.zip".into();
    assert!(
        install_first_working(
            &http,
            &named,
            data.path(),
            &cpu(),
            &accept_all,
            &|_, _, _| {}
        )
        .await
        .is_err()
    );
    // A release read from the real API cannot name a local server at all.
    let mut real = release.clone();
    real.api = String::new();
    let error = install_first_working(
        &http,
        &real,
        data.path(),
        &cpu(),
        &accept_all,
        &|_, _, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(error, InstallError::Download(..)), "{error}");
    assert!(installed_refs(data.path()).is_empty());
    // The same release at its official address installs.
    install_first_working(
        &http,
        &release,
        data.path(),
        &cpu(),
        &accept_all,
        &|_, _, _| {},
    )
    .await
    .unwrap();
}

#[tokio::test]
pub(super) async fn only_the_release_the_user_approved_is_installed() {
    let (url, release) = serve_cpu("b12900", "new").await;
    let http = reqwest::Client::new();
    let approved = fetch_approved(&http, &url, "b12900").await.unwrap();
    assert_eq!(approved.tag_name, release.tag_name);
    assert_eq!(approved.api, url);
    // The latest moved on between the approval and the install.
    let error = fetch_approved(&http, &url, "b12800").await.unwrap_err();
    assert!(
        matches!(&error, InstallError::Changed { approved, found } if approved == "b12800" && found == "b12900"),
        "{error}"
    );
    // Nothing approved, or something that is not a build, is not a release to fetch.
    for bad in ["", "latest", "../b12900", "b+1"] {
        assert!(fetch_approved(&http, &url, bad).await.is_err(), "{bad:?}");
    }
}

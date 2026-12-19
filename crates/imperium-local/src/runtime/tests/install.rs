use super::*;

/// Serves `files` at `/assets/<name>` and a release listing them at the API path.
pub(super) async fn serve(files: Vec<(String, Vec<u8>, Option<String>)>) -> (String, Release) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let mut app = Router::new();
    let mut assets = Vec::new();
    for (id, (name, body, digest)) in files.into_iter().enumerate() {
        let id = id + 1;
        assets.push(Asset {
            name: name.clone(),
            url: format!("{url}/repos/{LLAMA_CPP_REPOSITORY}/releases/assets/{id}"),
            size: body.len() as u64,
            digest: Some(
                digest.unwrap_or_else(|| format!("sha256:{}", hex(&Sha256::digest(&body)))),
            ),
        });
        app = app.route(
            &format!("/repos/{LLAMA_CPP_REPOSITORY}/releases/assets/{id}"),
            get_route(move || async move { body }),
        );
    }
    let release = Release {
        tag_name: REF.into(),
        assets,
        api: url.clone(),
    };
    let listing = serde_json::json!({
        "tag_name": REF,
        "assets": release.assets.iter().map(|asset| serde_json::json!({
            "name": asset.name, "url": asset.url, "size": asset.size, "digest": asset.digest,
        })).collect::<Vec<_>>(),
    })
    .to_string();
    app = app.route(
        &format!("/repos/{LLAMA_CPP_REPOSITORY}/releases/tags/{REF}"),
        get_route(move || async move { listing }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, release)
}

pub(super) fn exe() -> String {
    format!("llama-server{}", std::env::consts::EXE_SUFFIX)
}

pub(super) fn accept_all(_: String, _: PathBuf) -> Pin<Box<dyn Future<Output = Verdict> + Send>> {
    Box::pin(async { Verdict::Good })
}

#[tokio::test]
pub(super) async fn a_cuda_build_is_installed_with_its_runtime_beside_llama_server() {
    let main = "llama-b12180-bin-win-cuda-13.5-x64.zip";
    let cudart = "cudart-llama-bin-win-cuda-13.5-x64.zip";
    let exe = exe();
    let (url, _) = serve(vec![
        (
            main.into(),
            archive(main, &[(&exe, b"server"), ("ggml-cuda.dll", b"cuda")]),
            None,
        ),
        (
            cudart.into(),
            archive(cudart, &[("cudart64_13.dll", b"rt")]),
            None,
        ),
    ])
    .await;
    let http = reqwest::Client::new();
    let release = fetch_release(&http, &url, REF).await.unwrap();
    assert_eq!(release.assets.len(), 2);
    let data = tempfile::tempdir().unwrap();
    let seen = Mutex::new(Vec::new());
    let progress = |pack: &str, done: u64, total: u64| {
        seen.lock().unwrap().push((pack.to_string(), done, total));
    };
    let installed = install_first_working(
        &http,
        &release,
        data.path(),
        &["windows-x64-cuda13".to_string()],
        &accept_all,
        &progress,
    )
    .await
    .unwrap();
    let bin = pack_dir(data.path(), "windows-x64-cuda13").join("bin");
    assert_eq!(installed.server, bin.join(&exe));
    assert!(bin.join("cudart64_13.dll").is_file());
    assert!(bin.join("ggml-cuda.dll").is_file());
    assert!(
        pack_dir(data.path(), "windows-x64-cuda13")
            .join("imperium-runtime.json")
            .is_file()
    );
    let seen = seen.lock().unwrap();
    let total = release.assets.iter().map(|asset| asset.size).sum::<u64>();
    assert_eq!(
        seen.last().unwrap(),
        &("windows-x64-cuda13".to_string(), total, total)
    );
}

#[tokio::test]
pub(super) async fn tarballs_lose_their_top_folder() {
    let main = "llama-b12180-bin-ubuntu-x64.tar.gz";
    let exe = exe();
    let inner = format!("llama-b12180/{exe}");
    let (url, _) = serve(vec![(
        main.into(),
        archive(
            main,
            &[(&inner, b"server"), ("llama-b12180/libllama.so", b"lib")],
        ),
        None,
    )])
    .await;
    let http = reqwest::Client::new();
    let release = fetch_release(&http, &url, REF).await.unwrap();
    let data = tempfile::tempdir().unwrap();
    let installed = install_first_working(
        &http,
        &release,
        data.path(),
        &["linux-x64-cpu".to_string()],
        &accept_all,
        &|_, _, _| {},
    )
    .await
    .unwrap();
    assert!(installed.server.is_file());
    assert!(installed.server.with_file_name("libllama.so").is_file());
}

#[tokio::test]
pub(super) async fn tampered_downloads_are_refused_and_leave_the_install_alone() {
    let main = "llama-b12180-bin-win-cpu-x64.zip";
    let exe = exe();
    let http = reqwest::Client::new();
    let data = tempfile::tempdir().unwrap();
    let (_, good) = serve(vec![(main.into(), archive(main, &[(&exe, b"one")]), None)]).await;
    let packs = ["windows-x64-cpu".to_string()];
    let installed = install_first_working(
        &http,
        &good,
        data.path(),
        &packs,
        &accept_all,
        &|_, _, _| {},
    )
    .await
    .unwrap();
    let (_, tampered) = serve(vec![(
        main.into(),
        archive(main, &[(&exe, b"two")]),
        Some(format!("sha256:{}", "0".repeat(64))),
    )])
    .await;
    let error = install_first_working(
        &http,
        &tampered,
        data.path(),
        &packs,
        &accept_all,
        &|_, _, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(error, InstallError::Checksum { .. }), "{error}");
    assert_eq!(std::fs::read(&installed.server).unwrap(), b"one");
    let (_, unsigned) = serve(vec![(main.into(), archive(main, &[(&exe, b"two")]), None)]).await;
    let mut unsigned = unsigned;
    unsigned.assets[0].digest = None;
    let error = install_first_working(
        &http,
        &unsigned,
        data.path(),
        &packs,
        &accept_all,
        &|_, _, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(error, InstallError::NoDigest(_)), "{error}");
}

#[tokio::test]
pub(super) async fn archives_without_a_server_are_refused() {
    let main = "llama-b12180-bin-win-cpu-x64.zip";
    let (_, release) = serve(vec![(
        main.into(),
        archive(main, &[("README.md", b"hi")]),
        None,
    )])
    .await;
    let data = tempfile::tempdir().unwrap();
    let error = install_first_working(
        &reqwest::Client::new(),
        &release,
        data.path(),
        &["windows-x64-cpu".to_string()],
        &accept_all,
        &|_, _, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(error, InstallError::MissingServer(_)), "{error}");
    assert!(!pack_dir(data.path(), "windows-x64-cpu").exists());
}

#[tokio::test]
pub(super) async fn builds_that_do_not_work_give_way_to_the_next() {
    let exe = exe();
    let files: Vec<(String, Vec<u8>, Option<String>)> = [
        "llama-b12180-bin-win-cuda-13.5-x64.zip",
        "llama-b12180-bin-win-vulkan-x64.zip",
        "llama-b12180-bin-win-cpu-x64.zip",
    ]
    .iter()
    .map(|name| {
        (
            name.to_string(),
            archive(name, &[(&exe, name.as_bytes())]),
            None,
        )
    })
    .collect();
    let (_, release) = serve(files).await;
    let packs: Vec<String> = ["cuda13", "cuda12", "vulkan", "cpu"]
        .iter()
        .map(|backend| format!("windows-x64-{backend}"))
        .collect();
    let data = tempfile::tempdir().unwrap();
    let http = reqwest::Client::new();
    // CUDA does not start; Vulkan runs without the GPU; the CPU build works.
    let verify = |pack: String, _: PathBuf| {
        Box::pin(async move {
            if pack.ends_with("cuda13") {
                Verdict::Broken("missing DLL".into())
            } else if pack.ends_with("vulkan") {
                Verdict::NoGpu("no GPU".into())
            } else {
                Verdict::Good
            }
        }) as Pin<Box<dyn Future<Output = Verdict> + Send>>
    };
    let installed =
        install_first_working(&http, &release, data.path(), &packs, &verify, &|_, _, _| {})
            .await
            .unwrap();
    assert_eq!(installed.pack, "windows-x64-cpu");
    assert_eq!(installed.skipped.len(), 3, "{:?}", installed.skipped);
    assert!(installed.skipped[1].contains("no such build"));
    for gone in ["cuda13", "vulkan"] {
        assert!(!pack_dir(data.path(), &format!("windows-x64-{gone}")).exists());
    }
    // Without a working build, the one that runs (without the GPU) is kept.
    let data = tempfile::tempdir().unwrap();
    let no_cpu = |pack: String, _: PathBuf| {
        Box::pin(async move {
            if pack.ends_with("vulkan") {
                Verdict::NoGpu("no GPU".into())
            } else {
                Verdict::Broken("broken".into())
            }
        }) as Pin<Box<dyn Future<Output = Verdict> + Send>>
    };
    let installed =
        install_first_working(&http, &release, data.path(), &packs, &no_cpu, &|_, _, _| {})
            .await
            .unwrap();
    assert_eq!(installed.pack, "windows-x64-vulkan");
    assert!(installed.server.is_file());
    // Nothing runs: an error that says why each build was passed over.
    let none = |_: String, _: PathBuf| {
        Box::pin(async { Verdict::Broken("broken".into()) })
            as Pin<Box<dyn Future<Output = Verdict> + Send>>
    };
    let data = tempfile::tempdir().unwrap();
    let error = install_first_working(&http, &release, data.path(), &packs, &none, &|_, _, _| {})
        .await
        .unwrap_err();
    assert!(matches!(error, InstallError::NothingWorks(_)), "{error}");
    let error = install_first_working(
        &http,
        &release,
        data.path(),
        &["windows-x64-rocm".to_string()],
        &none,
        &|_, _, _| {},
    )
    .await
    .unwrap_err();
    assert!(matches!(error, InstallError::NoBuild { .. }), "{error}");
}

#[test]
pub(super) fn the_pinned_ref_is_read_from_the_env_file() {
    assert!(llama_cpp_ref().starts_with('b'), "{}", llama_cpp_ref());
}

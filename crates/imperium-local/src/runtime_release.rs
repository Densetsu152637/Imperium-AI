//! Keeping llama.cpp's own build up to date. llama.cpp has no updater, so Imperium reads the
//! latest release of `ggml-org/llama.cpp` from GitHub (a check made at most once a day, kept in
//! `runtimes/llama.cpp/update-check.json`, and never downloading anything), plans which build
//! suits this machine and what it costs ([`plan`]), and decides where an update of a
//! `llama-server` the user keeps outside Imperium's folders goes: in a sibling folder, never
//! over the user's own ([`beside`]).
//!
//! Downloads are verified against the SHA-256 digests the release lists for each asset, from
//! addresses under `https://api.github.com/repos/ggml-org/llama.cpp/releases/assets/` only; an
//! asset without a digest is refused.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::hardware::Hardware;
use crate::runtime::{
    InstallError, Release, check_origin, expected_sha256, packs_for, ref_build, releases_root,
    select, valid_ref,
};

/// Where the builds come from, as the user is shown it.
pub const SOURCE: &str = "github.com/ggml-org/llama.cpp";
/// How long a check stays current: one a day at most.
pub const CHECK_INTERVAL_S: u64 = 24 * 60 * 60;
const CACHE_FILE: &str = "update-check.json";

/// What the last successful check read, kept between runs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Checked {
    /// Unix seconds.
    pub checked_at: u64,
    pub release: Release,
}

fn cache_path(data_dir: &Path) -> PathBuf {
    releases_root(data_dir).join(CACHE_FILE)
}

/// The last check; `None` before the first, or when the file is unreadable or names a release
/// that is not a plain build.
pub fn read_cache(data_dir: &Path) -> Option<Checked> {
    let text = std::fs::read_to_string(cache_path(data_dir)).ok()?;
    let checked: Checked = serde_json::from_str(&text).ok()?;
    valid_ref(&checked.release.tag_name).then_some(checked)
}

/// Keeps `checked`.
pub fn write_cache(data_dir: &Path, checked: &Checked) -> std::io::Result<()> {
    let path = cache_path(data_dir);
    std::fs::create_dir_all(releases_root(data_dir))?;
    let temp = path.with_extension("json.tmp");
    let text = serde_json::to_string(checked).map_err(std::io::Error::other)?;
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, &path)
}

/// Seconds since the Unix epoch.
pub fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Whether the release should be read again at `now`: none was read, or the last was a day ago.
pub fn due(checked: Option<&Checked>, now: u64) -> bool {
    checked.is_none_or(|checked| now.saturating_sub(checked.checked_at) >= CHECK_INTERVAL_S)
}

/// Whether release `latest` is a newer build than `current` (the build number in use, from its
/// `--version` or its folder); `false` when either is unknown.
pub fn newer(latest: &str, current: Option<u64>) -> bool {
    matches!((ref_build(latest), current), (Some(latest), Some(current)) if latest > current)
}

/// What an update installs and costs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The release, such as `b12900`.
    pub release: String,
    /// The build tried first, such as `windows-x64-cuda13`.
    pub pack: String,
    /// Bytes to download for that build (its archive and companions).
    pub bytes: u64,
    /// The files that would be downloaded.
    pub assets: Vec<String>,
    /// Each file with the SHA-256 the release lists for it, as `name sha256:<hex>`: what the
    /// download is verified against, shown with the approval.
    pub digests: Vec<String>,
}

/// The builds to try for an update, best first: those of [`packs_for`], without the CPU build
/// when this machine has a GPU (an update never trades a GPU build for the CPU's).
pub fn update_packs(backend: &str, hardware: &Hardware) -> Vec<String> {
    let mut packs = packs_for(backend, hardware);
    let has_gpu = !hardware.gpus.is_empty() || hardware.unified_memory;
    if has_gpu && packs.iter().any(|pack| !pack.ends_with("-cpu")) {
        packs.retain(|pack| !pack.ends_with("-cpu"));
    }
    packs
}

/// What installing `release` for the first of `packs` it has would download, after checking
/// every build it could try: each asset must have a plain file name, an official address under
/// `api` (normally [`crate::runtime::GITHUB_API`]) and a SHA-256 digest.
pub fn plan(release: &Release, packs: &[String], api: &str) -> Result<Plan, InstallError> {
    if !valid_ref(&release.tag_name) {
        return Err(InstallError::Release(
            release.tag_name.clone(),
            "the release is not a build such as b12180".into(),
        ));
    }
    let mut first: Option<Plan> = None;
    for pack in packs {
        let Some(selection) = select(release, pack) else {
            continue;
        };
        let mut digests = Vec::new();
        for asset in &selection.assets {
            check_origin(api, asset)?;
            digests.push(format!("{} sha256:{}", asset.name, expected_sha256(asset)?));
        }
        if first.is_none() {
            first = Some(Plan {
                release: release.tag_name.clone(),
                pack: pack.clone(),
                bytes: selection.total_bytes(),
                assets: selection
                    .assets
                    .iter()
                    .map(|asset| asset.name.clone())
                    .collect(),
                digests,
            });
        }
    }
    first.ok_or_else(|| InstallError::NoBuild {
        release: release.tag_name.clone(),
        wanted: packs.join(", "),
    })
}

/// The folder an update of the `llama-server` at `server` goes in: the folder that holds its
/// release's folder (`D:/AI-Models/llama.cpp` for `D:/AI-Models/llama.cpp/b12823/bin/llama-server`).
/// Only for a `llama-server` in a folder named like a llama.cpp build (`b12823`, `llama-...`)
/// that has a parent folder of its own.
pub fn beside_container(server: &Path) -> Result<PathBuf, String> {
    let folder = server
        .parent()
        .ok_or_else(|| format!("{} has no folder", server.display()))?;
    let build = if folder
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
    {
        folder.parent().unwrap_or(folder)
    } else {
        folder
    };
    let name = build
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if ref_build(&name).is_none() && !name.starts_with("llama") {
        return Err(format!(
            "{} is not in a llama.cpp folder (one named like b12823 or llama-...), so there is no \
             sibling folder to put a newer build in",
            server.display()
        ));
    }
    build
        .parent()
        .filter(|container| container.file_name().is_some())
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            format!(
                "{} has no folder around its llama.cpp folder to put a newer build beside it",
                server.display()
            )
        })
}

/// The new folder for `release` next to the llama.cpp folder of `server`
/// (`D:/AI-Models/llama.cpp/b12900` for the example of [`beside_container`]).
pub fn beside(server: &Path, release: &str) -> Result<PathBuf, String> {
    if !valid_ref(release) {
        return Err(format!("{release} is not a llama.cpp build such as b12900"));
    }
    beside_container(server).map(|container| container.join(release))
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::io::Write;
    use std::pin::Pin;

    use axum::Router;
    use axum::routing::get;
    use imperium_api::encoding::hex;
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::runtime::Roots;
    use crate::runtime::{
        Place, Verdict, activate, fetch_approved, fetch_latest, install_first_working,
        install_first_working_at, installed_refs, pack_dir_in, read_active, server_path, use_build,
    };
    use crate::runtime_shared::{Elevation, Placed, PromoteError, Promotion, install_for_machine};

    fn exe() -> String {
        format!("llama-server{}", std::env::consts::EXE_SUFFIX)
    }

    /// An archive holding `files` (name, contents), zipped or tarred by `name`'s extension.
    fn archive(name: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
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
    async fn serve(tag: &str, files: Vec<(String, Vec<u8>, Option<String>)>) -> (String, Release) {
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

    fn accept_all(_: String, _: PathBuf) -> Pin<Box<dyn Future<Output = Verdict> + Send>> {
        Box::pin(async { Verdict::Good })
    }

    fn cpu_zip(tag: &str) -> String {
        format!("llama-{tag}-bin-win-cpu-x64.zip")
    }

    /// A server for `tag`'s Windows CPU build whose `llama-server` holds `marker`.
    async fn serve_cpu(tag: &str, marker: &str) -> (String, Release) {
        let name = cpu_zip(tag);
        let exe = exe();
        let body = archive(&name, &[(&exe, marker.as_bytes())]);
        serve(tag, vec![(name, body, None)]).await
    }

    fn cpu() -> Vec<String> {
        vec!["windows-x64-cpu".to_string()]
    }

    #[tokio::test]
    async fn the_latest_release_is_read_and_planned_for_this_machine() {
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
    async fn a_release_that_is_not_a_plain_build_is_refused() {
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
    async fn assets_without_a_digest_or_from_elsewhere_are_not_planned() {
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
    fn checks_are_made_at_most_once_a_day_and_cached() {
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
    fn newer_builds_are_told_from_older_ones_and_unknown_ones() {
        assert!(newer("b12900", Some(12823)));
        assert!(!newer("b12823", Some(12823)));
        assert!(!newer("b12000", Some(12823)));
        assert!(!newer("b12900", None));
        assert!(!newer("latest", Some(1)));
    }

    #[test]
    fn a_gpu_machine_updates_to_a_gpu_build_only() {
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
    fn a_sibling_folder_is_found_beside_the_users_llama_cpp_folder() {
        let new = |path: &str| {
            beside(Path::new(path), "b12900")
                .map(|folder| folder.to_string_lossy().replace('\\', "/"))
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
    async fn install_managed(data: &Path, tag: &str, marker: &str) -> PathBuf {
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

    fn hardware() -> Hardware {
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
    async fn an_update_installs_beside_the_old_build_and_can_be_rolled_back() {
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
    async fn at_most_two_builds_are_kept() {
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
    async fn a_download_that_does_not_match_its_digest_leaves_the_builds_alone() {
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
    async fn a_build_that_fails_its_smoke_test_is_not_switched_to() {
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
    async fn updating_a_folder_of_the_users_installs_beside_it_and_never_touches_it() {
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
    async fn a_failed_update_of_the_users_folder_leaves_only_what_was_there() {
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
    async fn an_archive_that_escapes_its_folder_is_refused() {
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
    async fn the_plan_lists_the_digests_the_download_is_checked_against() {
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
    async fn an_install_checks_where_each_asset_comes_from_whatever_planned_it() {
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
    async fn only_the_release_the_user_approved_is_installed() {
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

    fn trusted(_: &Path) -> Result<(), String> {
        Ok(())
    }

    fn elevation(run: fn(&Promotion) -> Result<(), String>) -> Elevation {
        Elevation {
            program_trusted: || Ok(()),
            run,
            secure: trusted,
        }
    }

    fn panic_if_elevated(_: &Promotion) -> Result<(), String> {
        panic!("no elevation is needed where the machine-wide folder is writable")
    }

    fn declined(_: &Promotion) -> Result<(), String> {
        Err("the administrator prompt was declined".into())
    }

    /// Claims success without copying anything.
    fn pretended(_: &Promotion) -> Result<(), String> {
        Ok(())
    }

    const NEVER_ELEVATE: fn() -> Elevation = || elevation(panic_if_elevated);

    async fn install_machine_wide(
        roots: &Roots,
        tag: &str,
        marker: &str,
        elevate: Elevation,
    ) -> Placed {
        install_machine_wide_as(roots, tag, marker, elevate, false).await
    }

    /// [`install_machine_wide`], saying whether the user asked for a rollback.
    async fn install_machine_wide_as(
        roots: &Roots,
        tag: &str,
        marker: &str,
        elevate: Elevation,
        rollback: bool,
    ) -> Placed {
        let (_, release) = serve_cpu(tag, marker).await;
        install_for_machine(
            &reqwest::Client::new(),
            &release,
            roots,
            &cpu(),
            &accept_all,
            &|_, _, _| {},
            elevate,
            rollback,
        )
        .await
        .unwrap()
    }

    /// An older release goes machine-wide only when the user asked to roll the machine-wide
    /// build back; otherwise it is installed for this user only and says why, and no
    /// administrator is asked.
    #[tokio::test]
    async fn an_older_release_goes_machine_wide_only_as_a_rollback_the_user_asked_for() {
        let data = tempfile::tempdir().unwrap();
        let machine = tempfile::tempdir().unwrap();
        let roots = Roots {
            shared: Some(machine.path().to_path_buf()),
            shared_trusted: true,
            user: data.path().to_path_buf(),
        };
        install_machine_wide(&roots, "b12900", "new", NEVER_ELEVATE()).await;
        let placed = install_machine_wide(&roots, "b12180", "old", NEVER_ELEVATE()).await;
        assert!(!placed.shared, "{}", placed.note);
        assert!(
            placed.note.contains("for this user only"),
            "{}",
            placed.note
        );
        assert!(
            placed.note.contains("machine-wide build b12900 is newer"),
            "{}",
            placed.note
        );
        assert!(placed.installed.server.starts_with(data.path()));
        assert_eq!(read_active(machine.path()).unwrap().release, "b12900");
        assert_eq!(read_active(data.path()).unwrap().release, "b12180");
        // Asked for, the machine-wide build is rolled back (here without a prompt: the folder
        // is writable).
        let placed = install_machine_wide_as(&roots, "b12180", "old", NEVER_ELEVATE(), true).await;
        assert!(placed.shared, "{}", placed.note);
        assert_eq!(read_active(machine.path()).unwrap().release, "b12180");
        assert_eq!(std::fs::read(&placed.installed.server).unwrap(), b"old");
    }

    fn github_unreachable(_: &Promotion) -> Result<(), String> {
        Err(PromoteError::describe_exit(6))
    }

    /// When the elevated run cannot reach GitHub (a proxy, offline), the install says that it
    /// contacts api.github.com directly, ignoring proxies, and that it stayed this user's.
    #[tokio::test]
    async fn an_elevated_run_without_github_says_it_ignores_proxies() {
        let data = tempfile::tempdir().unwrap();
        let blocker = data.path().join("not-a-folder");
        std::fs::write(&blocker, "").unwrap();
        let roots = Roots {
            shared: Some(blocker.join("Imperium")),
            shared_trusted: false,
            user: data.path().to_path_buf(),
        };
        let placed =
            install_machine_wide(&roots, "b12900", "mine", elevation(github_unreachable)).await;
        assert!(!placed.shared);
        for said in ["api.github.com", "ignores proxies", "for this user only"] {
            assert!(placed.note.contains(said), "{said}: {}", placed.note);
        }
    }

    #[tokio::test]
    async fn an_install_goes_machine_wide_when_it_may_and_the_users_copy_stays() {
        let data = tempfile::tempdir().unwrap();
        let machine = tempfile::tempdir().unwrap();
        // The user's own copy from before the machine-wide install.
        let mine = install_managed(data.path(), "b12180", "mine").await;
        let roots = Roots {
            shared: Some(machine.path().to_path_buf()),
            shared_trusted: true,
            user: data.path().to_path_buf(),
        };
        let placed = install_machine_wide(&roots, "b12180", "shared", NEVER_ELEVATE()).await;
        assert!(placed.shared, "{}", placed.note);
        assert!(placed.installed.server.starts_with(machine.path()));
        assert_eq!(std::fs::read(&placed.installed.server).unwrap(), b"shared");
        assert_eq!(read_active(machine.path()).unwrap().release, "b12180");
        // The daemon now reads the machine-wide build; the user's copy is not removed.
        let found = crate::runtime::installed_server(&cpu(), &roots, false).unwrap();
        assert_eq!(
            (found.server, found.shared),
            (placed.installed.server.clone(), true)
        );
        assert_eq!(std::fs::read(&mine).unwrap(), b"mine");
        assert!(
            !data
                .path()
                .join("runtimes")
                .join("machine-staging")
                .exists()
        );
    }

    #[tokio::test]
    async fn without_elevation_the_install_stays_the_users_and_says_so() {
        let data = tempfile::tempdir().unwrap();
        // A machine-wide folder this process cannot create (under a file).
        let blocker = data.path().join("not-a-folder");
        std::fs::write(&blocker, "").unwrap();
        let roots = Roots {
            shared: Some(blocker.join("Imperium")),
            shared_trusted: false,
            user: data.path().to_path_buf(),
        };
        for elevate in [elevation(declined), elevation(pretended)] {
            let placed = install_machine_wide(&roots, "b12900", "mine", elevate).await;
            assert!(!placed.shared);
            assert!(
                placed.note.contains("for this user only"),
                "{}",
                placed.note
            );
            assert!(placed.installed.server.starts_with(data.path()));
            assert!(
                !placed
                    .installed
                    .server
                    .starts_with(data.path().join("runtimes").join("machine-staging"))
            );
            assert_eq!(std::fs::read(&placed.installed.server).unwrap(), b"mine");
            assert_eq!(read_active(data.path()).unwrap().release, "b12900");
            assert!(
                !data
                    .path()
                    .join("runtimes")
                    .join("machine-staging")
                    .exists()
            );
        }
        let placed = install_machine_wide(&roots, "b12900", "mine", elevation(declined)).await;
        assert!(placed.note.contains("declined"), "{}", placed.note);
    }

    #[tokio::test]
    async fn a_failed_download_changes_neither_install() {
        let data = tempfile::tempdir().unwrap();
        let machine = tempfile::tempdir().unwrap();
        let roots = Roots {
            shared: Some(machine.path().to_path_buf()),
            shared_trusted: true,
            user: data.path().to_path_buf(),
        };
        let first = install_machine_wide(&roots, "b12180", "good", NEVER_ELEVATE()).await;
        let (_, tampered) = serve(
            "b12900",
            vec![(
                cpu_zip("b12900"),
                archive(&cpu_zip("b12900"), &[(&exe(), b"evil")]),
                Some(format!("sha256:{}", "0".repeat(64))),
            )],
        )
        .await;
        let error = install_for_machine(
            &reqwest::Client::new(),
            &tampered,
            &roots,
            &cpu(),
            &accept_all,
            &|_, _, _| {},
            NEVER_ELEVATE(),
            false,
        )
        .await
        .unwrap_err();
        assert!(matches!(error, InstallError::Checksum { .. }), "{error}");
        assert_eq!(read_active(machine.path()).unwrap().release, "b12180");
        assert_eq!(std::fs::read(&first.installed.server).unwrap(), b"good");
        assert!(installed_refs(data.path()).is_empty());
        assert!(
            !data
                .path()
                .join("runtimes")
                .join("machine-staging")
                .exists()
        );
    }
}

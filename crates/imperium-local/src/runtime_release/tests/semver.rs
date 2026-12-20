use super::*;

const V1_2_0: &str = include_str!("../../../tests/fixtures/llama-release/v1.2.0.json");
const B13368: &str = include_str!("../../../tests/fixtures/llama-release/b13368.json");
const B12180: &str = include_str!("../../../tests/fixtures/llama-release/b12180.json");
/// The text of v1.2.0's `nightly-tag.txt`, as llama.cpp serves it (its digest is in the fixture).
const MARKER: &str = "b13368\n";
const MARKER_ID: &str = "890012677";

/// A GitHub-like server replaying the recorded releases: `latest` is `latest_json`, the
/// semver release's marker and the builds are served at the addresses the API uses.
async fn replay(latest_json: &str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let own = |json: &str| json.replace("https://api.github.com", &url);
    let base = "/repos/ggml-org/llama.cpp/releases";
    let page = |json: &str| {
        let text = own(json);
        get(move || async move { text })
    };
    let app = Router::new()
        .route(&format!("{base}/latest"), page(latest_json))
        .route(&format!("{base}/tags/v1.2.0"), page(V1_2_0))
        .route(&format!("{base}/tags/b13368"), page(B13368))
        .route(&format!("{base}/tags/b12180"), page(B12180))
        .route(
            &format!("{base}/assets/{MARKER_ID}"),
            get(|| async { MARKER }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

fn packs() -> Vec<String> {
    [
        "windows-x64-cuda13",
        "windows-x64-vulkan",
        "windows-x64-cpu",
    ]
    .map(String::from)
    .to_vec()
}

#[test]
pub(super) fn the_recorded_marker_text_matches_its_recorded_digest() {
    let release: Release = serde_json::from_str(V1_2_0).unwrap();
    let marker = &release.assets[0];
    assert_eq!(marker.url.rsplit('/').next(), Some(MARKER_ID));
    let digest = format!("sha256:{}", hex(&Sha256::digest(MARKER.as_bytes())));
    assert_eq!(marker.digest.as_deref(), Some(digest.as_str()));
}

#[tokio::test]
pub(super) async fn a_semver_latest_release_is_read_as_the_build_it_publishes() {
    let url = replay(V1_2_0).await;
    let http = reqwest::Client::new();
    let release = fetch_latest(&http, &url).await.unwrap();
    assert_eq!(release.tag_name, "b13368");
    assert_eq!(release.api, url);
    let planned = plan(&release, &packs(), &url).unwrap();
    assert_eq!(planned.release, "b13368");
    assert_eq!(planned.pack, "windows-x64-cuda13");
    assert_eq!(
        planned.assets,
        [
            "llama-b13368-bin-win-cuda-13.5-x64.zip",
            "cudart-llama-bin-win-cuda-13.5-x64.zip"
        ]
    );
    assert!(planned.digests.iter().all(|line| line.contains(" sha256:")));
    // Chosen by either form of tag, the same build is read.
    assert_eq!(
        fetch_release(&http, &url, "v1.2.0").await.unwrap().tag_name,
        "b13368"
    );
    assert_eq!(
        fetch_release(&http, &url, "b13368").await.unwrap().tag_name,
        "b13368"
    );
    assert_eq!(
        fetch_release(&http, &url, "b12180").await.unwrap().tag_name,
        "b12180"
    );
    assert_eq!(
        fetch_exact(&http, &url, "b13368").await.unwrap().tag_name,
        "b13368"
    );
    for bad in ["", "latest", "v1.2", "../v1.2.0", "b+1"] {
        assert!(fetch_release(&http, &url, bad).await.is_err(), "{bad:?}");
    }
    assert!(
        fetch_exact(&http, &url, "v1.2.0").await.is_err(),
        "exact names a build"
    );
}

#[tokio::test]
pub(super) async fn an_old_style_latest_release_still_works() {
    let url = replay(B12180).await;
    let release = fetch_latest(&reqwest::Client::new(), &url).await.unwrap();
    assert_eq!(release.tag_name, "b12180");
    let planned = plan(&release, &packs(), &url).unwrap();
    assert_eq!(planned.assets[0], "llama-b12180-bin-win-cuda-13.5-x64.zip");
}

#[tokio::test]
pub(super) async fn the_update_decision_follows_the_build_the_release_publishes() {
    // The owner's build, `version: 1.1.0-dev (build 12823, commit 3ab385146)`.
    let current = build_number(Some("version: 1.1.0-dev (build 12823, commit 3ab385146)"));
    assert_eq!(current, Some(12823));
    let http = reqwest::Client::new();
    // Latest is v1.2.0, which publishes b13368: newer, and installable for this machine.
    let url = replay(V1_2_0).await;
    let latest = fetch_latest(&http, &url).await.unwrap();
    assert!(newer(&latest.tag_name, current));
    assert!(plan(&latest, &packs(), &url).is_ok());
    // The same machine on that very build, or on a later one, is up to date.
    assert!(!newer(&latest.tag_name, Some(13368)));
    assert!(!newer(&latest.tag_name, Some(13525)));
    // An older latest (an old-style release) is no update for it.
    let old = fetch_latest(&http, &replay(B12180).await).await.unwrap();
    assert!(!newer(&old.tag_name, current));
    // A build with no known number is never called outdated.
    assert!(!newer(&latest.tag_name, None));
}

#[tokio::test]
pub(super) async fn a_semver_release_with_a_bad_marker_is_refused() {
    let http = reqwest::Client::new();
    // The marker's digest is checked: a tampered text is not trusted.
    let tampered = V1_2_0.replace("751931f6", "751931f7");
    let error = fetch_latest(&http, &replay(&tampered).await)
        .await
        .unwrap_err();
    assert!(matches!(error, InstallError::Checksum { .. }), "{error}");
    // A semver release with no marker and no build assets names no build.
    let bare = r#"{"tag_name":"v1.3.0","assets":[]}"#;
    let error = fetch_latest(&http, &replay(bare).await).await.unwrap_err();
    assert!(matches!(error, InstallError::Release(..)), "{error}");
    // A marker outside the official address is never fetched.
    let moved = V1_2_0.replace("api.github.com/repos", "api.github.com/other");
    let error = fetch_latest(&http, &replay(&moved).await)
        .await
        .unwrap_err();
    assert!(matches!(error, InstallError::Download(..)), "{error}");
}

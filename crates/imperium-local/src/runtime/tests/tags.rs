use std::cmp::Ordering;

use super::*;

const V1_2_0: &str = include_str!("../../../tests/fixtures/llama-release/v1.2.0.json");
const B13368: &str = include_str!("../../../tests/fixtures/llama-release/b13368.json");
const B12180: &str = include_str!("../../../tests/fixtures/llama-release/b12180.json");

fn load(json: &str) -> Release {
    serde_json::from_str(json).unwrap()
}

fn semver(major: u64, minor: u64, patch: u64, pre: Option<&str>) -> ReleaseTag {
    ReleaseTag::Semver(Semver {
        major,
        minor,
        patch,
        pre: pre.map(str::to_string),
    })
}

#[test]
pub(super) fn both_tag_forms_are_read() {
    assert_eq!(parse_tag("b12180"), Some(ReleaseTag::Build(12180)));
    assert_eq!(parse_tag("v1.2.0"), Some(semver(1, 2, 0, None)));
    assert_eq!(parse_tag("v10.0.31"), Some(semver(10, 0, 31, None)));
    assert_eq!(
        parse_tag("v1.3.0-rc.1"),
        Some(semver(1, 3, 0, Some("rc.1")))
    );
    assert_eq!(parse_tag("v1.1.0-dev"), Some(semver(1, 1, 0, Some("dev"))));
    for bad in [
        "",
        "b",
        "12180",
        "b+5",
        "b12180/x",
        "v1",
        "v1.2",
        "v1.2.3.4",
        "v1.2.x",
        "v1.2.0-",
        "v1.2.0+meta",
        "v1.2.0-a..b",
        "../v1.2.0",
        "V1.2.0",
        "latest",
        "v1.2.0/../x",
        "b1234567890",
    ] {
        assert_eq!(parse_tag(bad), None, "{bad:?}");
        assert!(!valid_tag(bad), "{bad:?}");
    }
    // Only a build tag is a folder name of an installed build.
    assert!(valid_ref("b12180") && !valid_ref("v1.2.0"));
}

#[test]
pub(super) fn tags_are_compared_across_both_forms() {
    let build = |tag| (tag, None);
    assert_eq!(
        compare(build("b12180"), build("b12900")),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare(build("b12900"), build("b12900")),
        Some(Ordering::Equal)
    );
    assert_eq!(
        compare(build("v1.1.0"), build("v1.2.0")),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare(build("v1.10.0"), build("v1.9.9")),
        Some(Ordering::Greater)
    );
    assert_eq!(
        compare(build("v1.2.0-rc.1"), build("v1.2.0")),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare(build("v1.2.0-rc.2"), build("v1.2.0-rc.10")),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare(build("v1.2.0-rc"), build("v1.2.0-rc.1")),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare(build("v1.2.0-1"), build("v1.2.0-alpha")),
        Some(Ordering::Less)
    );
    // A semver release against a build tag goes by the build it publishes.
    assert_eq!(
        compare(("v1.2.0", Some(13368)), build("b12823")),
        Some(Ordering::Greater)
    );
    assert_eq!(
        compare(build("b12823"), ("v1.2.0", Some(13368))),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare(("v1.1.0", Some(12774)), build("b12823")),
        Some(Ordering::Less)
    );
    assert_eq!(
        compare(("v1.2.0", Some(13368)), build("b13368")),
        Some(Ordering::Equal)
    );
    // Without a known build number there is no order against a build tag.
    assert_eq!(compare(build("v1.2.0"), build("b12823")), None);
    assert_eq!(compare(build("b12823"), build("v1.2.0")), None);
    assert_eq!(compare(build("v1.2.0"), build("nonsense")), None);
}

#[test]
pub(super) fn a_semver_releases_build_is_found_in_its_marker_or_assets() {
    let v120 = load(V1_2_0);
    assert_eq!(v120.tag_name, "v1.2.0");
    assert_eq!(assets_build(&v120.assets), None, "it publishes no binaries");
    assert!(v120.assets.iter().any(|asset| asset.name == MARKER_ASSET));
    assert_eq!(
        marker_build(
            "b13368
"
        ),
        Some(13368)
    );
    assert_eq!(marker_build("  b13368 "), Some(13368));
    for bad in ["", "v1.2.0", "13368", "b13368; rm -rf /", "<html>"] {
        assert_eq!(marker_build(bad), None, "{bad:?}");
    }
    assert_eq!(assets_build(&load(B13368).assets), Some(13368));
    assert_eq!(assets_build(&load(B12180).assets), Some(12180));
}

#[test]
pub(super) fn versions_are_read_in_both_forms() {
    let version = |text| build_number(Some(text));
    assert_eq!(
        version("version: 1.1.0-dev (build 12823, commit 3ab385146)"),
        Some(12823)
    );
    assert_eq!(
        version("version: 1.2.0 (build 13368, commit 7b923e60a)"),
        Some(13368)
    );
    assert_eq!(version("version: 12823 (3ab385146)"), Some(12823));
    assert_eq!(version("version: b12823 (3ab385146)"), Some(12823));
    assert_eq!(version("  version: 6000 (58670d1)"), Some(6000));
    assert_eq!(
        version("version: 1.2.0 (3ab385146)"),
        None,
        "no build number named"
    );
    assert_eq!(version("version: 1.2.0 (build )"), None);
    assert_eq!(version("built with MSVC"), None);
    assert_eq!(build_number(None), None);
}

/// The assets that install each pack from `release`, main archive first.
fn picked(release: &Release, pack: &str) -> Vec<String> {
    names(select(release, pack))
}

#[test]
pub(super) fn the_packs_are_chosen_from_a_recorded_semver_era_release() {
    let release = load(B13368);
    assert_eq!(release.tag_name, "b13368");
    assert_eq!(
        picked(&release, "windows-x64-cuda13"),
        [
            "llama-b13368-bin-win-cuda-13.5-x64.zip",
            "cudart-llama-bin-win-cuda-13.5-x64.zip"
        ]
    );
    assert_eq!(
        picked(&release, "windows-x64-cuda12"),
        [
            "llama-b13368-bin-win-cuda-12.4-x64.zip",
            "cudart-llama-bin-win-cuda-12.4-x64.zip"
        ]
    );
    assert_eq!(
        picked(&release, "windows-x64-vulkan"),
        ["llama-b13368-bin-win-vulkan-x64.zip"]
    );
    assert_eq!(
        picked(&release, "windows-x64-cpu"),
        ["llama-b13368-bin-win-cpu-x64.zip"]
    );
    assert_eq!(
        picked(&release, "windows-x64-rocm"),
        ["llama-b13368-bin-win-rocm-10.0-x64.zip"]
    );
    assert_eq!(
        picked(&release, "linux-x64-cpu"),
        ["llama-b13368-bin-ubuntu-x64.tar.gz"]
    );
    assert_eq!(
        picked(&release, "linux-x64-cuda13"),
        [
            "llama-b13368-bin-ubuntu-cuda-13.5-x64.tar.gz",
            "cudart-llama-b13368-bin-ubuntu-cuda-13.5-x64.tar.gz"
        ]
    );
    assert_eq!(
        picked(&release, "macos-arm64-metal"),
        ["llama-b13368-bin-macos-arm64.tar.gz"]
    );
}

#[test]
pub(super) fn the_packs_are_chosen_from_a_recorded_old_release() {
    let release = load(B12180);
    assert_eq!(release.tag_name, "b12180");
    assert_eq!(
        picked(&release, "windows-x64-cuda13"),
        [
            "llama-b12180-bin-win-cuda-13.5-x64.zip",
            "cudart-llama-bin-win-cuda-13.5-x64.zip"
        ]
    );
    assert_eq!(
        picked(&release, "windows-x64-vulkan"),
        ["llama-b12180-bin-win-vulkan-x64.zip"]
    );
    assert_eq!(
        picked(&release, "windows-x64-cpu"),
        ["llama-b12180-bin-win-cpu-x64.zip"]
    );
    assert_eq!(
        picked(&release, "linux-x64-cpu"),
        ["llama-b12180-bin-ubuntu-x64.tar.gz"]
    );
    // The semver release itself has no build to select from.
    assert_eq!(
        picked(&load(V1_2_0), "windows-x64-cpu"),
        Vec::<String>::new()
    );
}

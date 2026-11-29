// The build's version string, shared by the build scripts of `imperium-cli` and `imperium-core`
// (`include!`d from each `build.rs`; it is not a crate, so no dependency is added).
//
// It sets `IMPERIUM_BUILD_VERSION_STRING`, which the crate reads with `env!`:
//
// - a release build (CI sets `IMPERIUM_BUILD_VERSION` to the tag without its `v`, and
//   `IMPERIUM_BUILD_COMMIT` to the commit): `0.2.281-experimental (223a0d02)`;
// - any other build: `<crate version>-dev (<short commit, or "unknown">)`, the commit read from
//   `git rev-parse` run from the crate's directory when that is inside the project's own checkout.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The characters of the commit shown.
const SHORT_COMMIT: usize = 8;

fn emit_build_version() {
    println!("cargo:rerun-if-env-changed=IMPERIUM_BUILD_VERSION");
    println!("cargo:rerun-if-env-changed=IMPERIUM_BUILD_COMMIT");
    let release = non_empty_env("IMPERIUM_BUILD_VERSION")
        .map(|version| version.trim_start_matches('v').to_string())
        .filter(|version| !version.is_empty());
    let commit = non_empty_env("IMPERIUM_BUILD_COMMIT")
        .or_else(git_commit)
        .map(|commit| commit.chars().take(SHORT_COMMIT).collect::<String>())
        .unwrap_or_else(|| "unknown".into());
    let version = release.unwrap_or_else(|| {
        format!(
            "{}-dev",
            std::env::var("CARGO_PKG_VERSION").unwrap_or_default()
        )
    });
    println!("cargo:rustc-env=IMPERIUM_BUILD_VERSION_STRING={version} ({commit})");
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// The checkout's head, when `git` and a repository are there; a build outside one (a source
/// archive, a vendored copy) has none, and that is not an error.
fn git_commit() -> Option<String> {
    if !in_own_checkout() {
        return None;
    }
    watch_git_head();
    git(&["rev-parse", "--short=8", "HEAD"])
}

/// The crate's own directory, where every `git` call runs.
fn manifest_dir() -> Option<PathBuf> {
    std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from)
}

/// Whether the repository `git` finds from the manifest directory is this crate's own: its
/// top-level contains the directory and tracks the crate's `Cargo.toml`. A source archive
/// unpacked inside some other repository is neither, so it prints `unknown` rather than that
/// repository's commit.
fn in_own_checkout() -> bool {
    let Some(dir) = manifest_dir().and_then(|dir| dir.canonicalize().ok()) else {
        return false;
    };
    let Some(top) =
        git(&["rev-parse", "--show-toplevel"]).and_then(|top| Path::new(&top).canonicalize().ok())
    else {
        return false;
    };
    dir.starts_with(top) && git(&["ls-files", "--error-unmatch", "Cargo.toml"]).is_some()
}

/// Rebuild when the checked-out commit moves, so a development build does not keep a stale one.
/// Only paths that exist are watched: Cargo treats a missing one as always changed, and after
/// `git gc` or `git pack-refs` the branch's loose ref is gone (`packed-refs` holds it).
fn watch_git_head() {
    let dir = manifest_dir();
    for path in [
        git(&["rev-parse", "--git-path", "HEAD"]),
        git(&["symbolic-ref", "-q", "HEAD"])
            .and_then(|reference| git(&["rev-parse", "--git-path", &reference])),
        git(&["rev-parse", "--git-path", "packed-refs"]),
    ]
    .into_iter()
    .flatten()
    {
        let exists = match &dir {
            Some(dir) => dir.join(&path).exists(),
            None => Path::new(&path).exists(),
        };
        if exists {
            println!("cargo:rerun-if-changed={path}");
        }
    }
}

/// Runs `git` from the crate's manifest directory.
fn git(args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    if let Some(dir) = manifest_dir() {
        command.arg("-C").arg(dir);
    }
    let output = command.args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

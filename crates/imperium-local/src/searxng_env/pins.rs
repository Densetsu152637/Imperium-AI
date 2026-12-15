//! What the install is pinned to: the commit, the archive digest, the lock, the launcher and the engine lists.

/// Imperium's launcher: the gate and the server entry points, written beside each install.
pub const LAUNCHER: &str = include_str!("../../../../runtimes/searxng/imperium_searxng.py");
/// The hashed, wheels-only lock the install syncs from.
pub const LOCK: &str = include_str!("../../../../runtimes/searxng/requirements.lock");
pub(super) const PINS: &str = include_str!("../../../../runtimes/searxng.env");
pub(super) const ENGINES: &str = include_str!("../../../../runtimes/searxng/engines.txt");
pub(super) const ENGINES_EXTRA: &str =
    include_str!("../../../../runtimes/searxng/engines-extra.txt");
pub(super) const ENGINES_OPTIONAL: &str =
    include_str!("../../../../runtimes/searxng/engines-optional.txt");
pub(super) const ENGINES_REFUSED: &str =
    include_str!("../../../../runtimes/searxng/engines-refused.txt");

/// Where the downloads come from, as the user is shown it.
pub const SOURCE: &str = "github.com/searxng/searxng";
/// SearXNG's licence, shown before the install.
pub const LICENCE: &str = "AGPL-3.0";
pub(super) fn lookup(key: &str) -> Option<&'static str> {
    PINS.lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .map(str::trim)
}

pub(super) fn pinned(key: &str) -> &'static str {
    lookup(key).unwrap_or_else(|| panic!("runtimes/searxng.env sets {key}"))
}

/// The SearXNG commit installed, pinned in `runtimes/searxng.env`.
pub fn pinned_commit() -> &'static str {
    pinned("SEARXNG_COMMIT")
}

/// The SHA-256 GitHub's archive of [`pinned_commit`] must have.
pub fn pinned_archive_sha256() -> &'static str {
    pinned("SEARXNG_ARCHIVE_SHA256")
}

/// The Python the virtual environment is made with, such as `3.12`.
pub fn pinned_python() -> &'static str {
    pinned("SEARXNG_PYTHON")
}

/// The target name uv names its release assets with, for this machine.
pub fn uv_target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        ("windows", "aarch64") => Some("aarch64-pc-windows-msvc"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-gnu"),
        _ => None,
    }
}

/// The pinned SHA-256 of the uv release asset for `target`.
pub fn uv_sha256(target: &str) -> Option<&'static str> {
    lookup(&format!("UV_SHA256_{}", target.replace('-', "_")))
}

/// Whether `commit` is a full lowercase 40-hex commit id.
pub fn valid_commit(commit: &str) -> bool {
    commit.len() == 40
        && commit
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The first twelve characters of `commit`: the folder an install lives in.
pub fn commit12(commit: &str) -> &str {
    &commit[..commit.len().min(12)]
}

pub(super) fn valid_commit12(name: &str) -> bool {
    name.len() == 12 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The engines on by default: upstream's general-category defaults and the extras the user chose
/// (`runtimes/searxng/engines.txt` and `engines-extra.txt`).
pub fn default_engines() -> Vec<String> {
    let mut names = Vec::new();
    for line in ENGINES.lines().chain(ENGINES_EXTRA.lines()) {
        let line = line.trim();
        if !line.is_empty() && !line.starts_with('#') && !names.iter().any(|name| name == line) {
            names.push(line.to_string());
        }
    }
    names
}

/// Engines that are off by default because their setup needs a setting the user must give (the
/// Wikimedia ones need a contact URL, which is sent to Wikimedia). `runtimes/searxng/engines-optional.txt`.
pub fn optional_engines() -> Vec<String> {
    ENGINES_OPTIONAL
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

/// The engines that handle a challenge page, which are never enabled
/// (`runtimes/searxng/engines-refused.txt`).
pub fn refused_engines() -> Vec<String> {
    ENGINES_REFUSED
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect()
}

// ---- layout and records ----------------------------------------------------------------------

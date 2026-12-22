//! The environment a command of the install is allowed to see.

use std::collections::BTreeSet;
use std::path::Path;

/// The environment an install command gets: nothing else is inherited. Imperium sets
/// `UV_CACHE_DIR` and `UV_PYTHON_INSTALL_DIR` itself.
pub(super) const ENV_ALLOW: &[&str] = &[
    "PATH",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "TMPDIR",
    "HOME",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
];

pub(super) fn allowed(name: &str) -> bool {
    ENV_ALLOW.iter().any(|allowed| {
        if cfg!(windows) {
            allowed.eq_ignore_ascii_case(name)
        } else {
            *allowed == name
        }
    })
}

/// The environment of the install commands built from `vars`: only the allowlist, plus the uv
/// cache and Python folders Imperium chooses. Every other `UV_*` and `PIP_*` (a mirror, an
/// index, a downloads list, a switch that turns hash checks off) is dropped.
pub fn install_env(
    vars: impl IntoIterator<Item = (String, String)>,
    uv_cache: &Path,
    uv_python: &Path,
) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> =
        vars.into_iter().filter(|(name, _)| allowed(name)).collect();
    env.push((
        "UV_CACHE_DIR".into(),
        uv_cache.to_string_lossy().into_owned(),
    ));
    env.push((
        "UV_PYTHON_INSTALL_DIR".into(),
        uv_python.to_string_lossy().into_owned(),
    ));
    env
}

/// The `UV_*` and `PIP_*` variable names in `names`, which the install drops. The prompt lists
/// them, never their values.
pub fn dropped_variables(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let dropped: BTreeSet<String> = names
        .into_iter()
        .filter(|name| {
            let upper = name.to_ascii_uppercase();
            upper.starts_with("UV_") || upper.starts_with("PIP_")
        })
        .collect();
    dropped.into_iter().collect()
}

// ---- running commands and fetching files -----------------------------------------------------

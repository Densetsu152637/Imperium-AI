//! The cloud files kept in the data folder.

use super::*;

/// What `<data>/cloud/account.json` holds: who the key belongs to (never the key).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct AccountRecord {
    pub(super) email: String,
    pub(super) provider: String,
    pub(super) key_hint: String,
}

/// The security notices already announced.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct SeenNotices {
    pub(super) seen: Vec<String>,
}

/// Most notice ids remembered.
pub(super) const MAX_SEEN: usize = 500;

pub(super) fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Writes `value` to `path` through a temporary file beside it.
pub(super) fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text).map_err(|error| format!("{}: {error}", path.display()))?;
    std::fs::rename(&temporary, path).map_err(|error| format!("{}: {error}", path.display()))
}

pub(super) fn account_file(state: &DaemonState) -> PathBuf {
    cloud_dir(state.paths()).join("account.json")
}

pub(super) fn limits_file(state: &DaemonState) -> PathBuf {
    cloud_dir(state.paths()).join("limits.json")
}

pub(super) fn notices_file(state: &DaemonState) -> PathBuf {
    cloud_dir(state.paths()).join("notices.json")
}

/// The stored device key, when there is one and it is well formed.
pub(super) fn stored_key(state: &DaemonState) -> Option<ApiKey> {
    let text = secrets(state).load(CloudSecret::Key).ok().flatten()?;
    ApiKey::parse(&text).ok()
}

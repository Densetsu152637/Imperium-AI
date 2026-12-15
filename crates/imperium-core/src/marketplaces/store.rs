//! The record of added marketplaces and the locks around changing it.

use super::*;

/// What the daemon last read of one marketplace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Record {
    /// The commit of the clone; none for a folder.
    pub(super) commit: Option<String>,
    pub(super) read_unix_ms: u64,
    /// SHA-256 of each entry's canonical JSON, by plugin name: what a refresh compares.
    pub(super) plugins: BTreeMap<String, String>,
    pub(super) problems: Vec<String>,
}

pub(super) type Store = BTreeMap<String, Record>;

/// Serialises read-modify-write of the record file.
pub(super) static STORE_LOCK: Mutex<()> = Mutex::new(());

/// One network operation at a time: two clones of the same marketplace would race on its folder.
pub(super) static OPERATIONS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(super) fn store_path(state: &DaemonState) -> PathBuf {
    state.paths().data_dir().join("marketplaces.json")
}

pub(super) fn clones_dir(state: &DaemonState) -> PathBuf {
    state.paths().data_dir().join("marketplaces")
}

/// The folder name a marketplace's clone is kept under: its name in lower case, so two names
/// that differ only by letter case (one folder on Windows and macOS) can never share a clone,
/// and a digest for a name that is not a safe folder name at all (it cannot get here from the
/// settings, which refuse such names; this keeps the path inside the clones folder regardless).
pub(super) fn clone_key(name: &str) -> String {
    if imperium_config::valid_marketplace_name(name) {
        name.to_ascii_lowercase()
    } else {
        format!("invalid-{}", &hex(&Sha256::digest(name.as_bytes()))[..16])
    }
}

pub(super) fn clone_dir(state: &DaemonState, name: &str) -> PathBuf {
    clones_dir(state).join(clone_key(name))
}

/// The records: empty when there is no file, or when it cannot be read (it is only a cache of
/// what the marketplaces said, rebuilt by the next refresh).
pub(super) fn load_store(state: &DaemonState) -> Store {
    match std::fs::read_to_string(store_path(state)) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
            tracing::warn!(%error, "the marketplace record file is corrupt");
            Store::new()
        }),
        Err(_) => Store::new(),
    }
}

/// Changes the records under the lock and writes them back.
pub(super) fn update_store(
    state: &DaemonState,
    change: impl FnOnce(&mut Store),
) -> Result<(), String> {
    let _guard = STORE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut store = load_store(state);
    change(&mut store);
    let path = store_path(state);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(&store).map_err(|error| error.to_string())?;
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text).map_err(|error| format!("{}: {error}", path.display()))?;
    std::fs::rename(&temporary, &path).map_err(|error| format!("{}: {error}", path.display()))
}

/// The settings as the files and environment say now (the daemon's own copy is from its start).
pub(super) fn current_settings(state: &DaemonState) -> Result<Settings, String> {
    imperium_config::load(state.paths(), None, std::env::vars())
        .and_then(|config| config.settings())
        .map_err(|error| error.to_string())
}

/// Whether a marketplace of this name (letter case ignored) is configured, turned off or not.
pub(crate) fn is_added(state: &DaemonState, name: &str) -> bool {
    current_settings(state).is_ok_and(|settings| {
        settings
            .plugins
            .marketplaces
            .keys()
            .any(|added| added.eq_ignore_ascii_case(name))
    })
}

/// Held while a plugin is copied out of a marketplace's own repository, so a refresh cannot
/// replace the clone under the copy.
pub(crate) async fn lock() -> tokio::sync::MutexGuard<'static, ()> {
    OPERATIONS.lock().await
}

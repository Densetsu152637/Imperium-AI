//! Which install is in use: status, switching, rollback and removal.

use super::layout::{
    Active, Managed, active_path, installed, managed, read_active, read_managed, root, write_atomic,
};
use super::pins::{commit12, pinned_commit, valid_commit12};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;

/// What the app and the CLI show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub installed: Option<Managed>,
    pub previous: Option<String>,
    /// The commit this Imperium installs.
    pub pinned: String,
    /// An install exists and is not the running Imperium's pin. An offline comparison.
    pub update_available: bool,
}

/// The state of the install, without any network.
pub fn status(data_dir: &Path) -> Status {
    let installed = managed(data_dir);
    let update_available = installed
        .as_ref()
        .is_some_and(|record| record.commit != pinned_commit());
    Status {
        previous: read_active(data_dir).and_then(|active| active.previous),
        installed,
        pinned: pinned_commit().to_string(),
        update_available,
    }
}

/// Switches to the complete install of `commit`, keeps the one used before as `previous`, and
/// deletes every other install (never more than two stay). Files of an install still in use
/// (on Windows) are left for a later try.
pub fn activate(data_dir: &Path, commit: &str) -> std::io::Result<()> {
    if read_managed(data_dir, commit).is_none() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("{} is not an installed SearXNG", commit12(commit)),
        ));
    }
    let previous = match read_active(data_dir) {
        Some(old) if old.commit != commit => Some(old.commit),
        Some(old) => old.previous,
        None => installed(data_dir)
            .into_iter()
            .map(|record| record.commit)
            .find(|other| other != commit),
    }
    .filter(|other| other != commit && read_managed(data_dir, other).is_some());
    let active = Active {
        commit: commit.to_string(),
        previous,
    };
    std::fs::create_dir_all(root(data_dir))?;
    let text = serde_json::to_string_pretty(&active).map_err(std::io::Error::other)?;
    write_atomic(&active_path(data_dir), text)?;
    prune(data_dir, &active);
    Ok(())
}

/// Deletes the install folders that are neither in use nor kept for rollback, and the leftovers
/// of installs that never finished.
pub(super) fn prune(data_dir: &Path, active: &Active) {
    let keep: BTreeSet<&str> = std::iter::once(active.commit.as_str())
        .chain(active.previous.as_deref())
        .map(commit12)
        .collect();
    for entry in std::fs::read_dir(root(data_dir))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().into_owned();
        if valid_commit12(&name) && !keep.contains(name.as_str()) {
            match std::fs::remove_dir_all(entry.path()) {
                Ok(()) => tracing::info!(install = %name, "removed an old SearXNG install"),
                Err(error) => {
                    tracing::debug!(install = %name, %error, "old SearXNG install not removed yet");
                }
            }
        }
    }
}

/// Switches to an installed commit (`imperium search local use --commit`), from a full commit or
/// its first twelve or more characters. Downloads nothing.
pub fn use_commit(data_dir: &Path, wanted: &str) -> Result<Managed, String> {
    let wanted = wanted.trim();
    if wanted.len() < 12
        || !wanted
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(format!(
            "{wanted:?} is not a SearXNG commit: give at least its first twelve hex characters"
        ));
    }
    let all = installed(data_dir);
    let mut matching = all
        .iter()
        .filter(|record| record.commit.starts_with(wanted));
    let (Some(record), None) = (matching.next(), matching.next()) else {
        let known: Vec<&str> = all.iter().map(|record| commit12(&record.commit)).collect();
        return Err(format!(
            "{wanted} is not one installed SearXNG (installed: {})",
            if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            }
        ));
    };
    activate(data_dir, &record.commit).map_err(|error| error.to_string())?;
    Ok(record.clone())
}

/// Removes every SearXNG install and its run folder. The instance must be stopped first. The
/// shared `uv` and its Python builds under `runtimes/uv` stay.
pub fn remove(data_dir: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(root(data_dir)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!(
            "could not remove {}: {error}",
            root(data_dir).display()
        )),
    }
}

// ---- the environment an install command gets -------------------------------------------------

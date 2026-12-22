//! A pack's release version, and the newest release of its plugin installed on this machine.

use std::path::{Path, PathBuf};

use super::Tree;

/// The `version` in `.claude-plugin/plugin.json`.
pub(super) fn plugin_version(tree: &dyn Tree) -> Option<String> {
    let text = tree.read(".claude-plugin/plugin.json")?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value
        .get("version")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|version| !version.is_empty())
        .map(str::to_string)
}

/// The newest version of `plugin` in the plugin caches of the agent hosts whose config folders
/// are `homes`: `<home>/plugins/cache/<marketplace>/<plugin>/<version>/`. Folders that are not a
/// dotted version number are ignored.
pub fn newest_installed(plugin: &str, homes: &[PathBuf]) -> Option<String> {
    homes
        .iter()
        .flat_map(|home| folders(&home.join("plugins/cache")))
        .flat_map(|marketplace| folders(&marketplace.join(plugin)))
        .filter_map(|folder| {
            let name = folder.file_name()?.to_str()?.to_string();
            Some((numbers(&name)?, name))
        })
        .max()
        .map(|(_, name)| name)
}

fn folders(dir: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
}

/// The numbers of a dotted version, for ordering: `0.10.0` is newer than `0.9.2`.
fn numbers(version: &str) -> Option<Vec<u64>> {
    version.split('.').map(|part| part.parse().ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::newest_installed;

    #[test]
    fn the_newest_installed_version_is_ordered_by_number() {
        let claude = tempfile::tempdir().unwrap();
        let codex = tempfile::tempdir().unwrap();
        for (home, version) in [
            (&claude, "0.9.2"),
            (&claude, "0.10.0"),
            (&codex, "0.17.1"),
            (&codex, "unknown"),
        ] {
            let folder = home.path().join("plugins/cache/market/doctrine");
            std::fs::create_dir_all(folder.join(version)).unwrap();
        }
        let homes = [claude.path().to_path_buf(), codex.path().to_path_buf()];
        assert_eq!(
            newest_installed("doctrine", &homes).as_deref(),
            Some("0.17.1")
        );
        assert_eq!(
            newest_installed("doctrine", &homes[..1]).as_deref(),
            Some("0.10.0")
        );
        assert_eq!(newest_installed("absent", &homes), None);
    }
}

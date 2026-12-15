//! Finding the plugin folders under the given directories, the load-time gate, and the checks
//! on paths a manifest declares.

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::ENTRY_FILE;
use super::MANIFEST_FILE;
use super::Plugin;
use super::PluginSecrets;
use super::SOURCE_FILE;
use super::load::load;

/// Loads each plugin folder in `dirs` (folders that themselves hold plugins are searched one
/// level down). Returns the plugins and problems worth telling the user about. A plugin whose
/// folder is in `downloaded` reads no daemon environment and its hooks never rewrite.
pub fn discover(
    dirs: &[PathBuf],
    server_timeout: Duration,
    downloaded: &[PathBuf],
) -> (Vec<Plugin>, Vec<String>) {
    discover_gated(dirs, server_timeout, downloaded, None)
}

/// [`discover_with`] with no secrets.
pub fn discover_gated(
    dirs: &[PathBuf],
    server_timeout: Duration,
    downloaded: &[PathBuf],
    gate: Option<(PathBuf, &[PathBuf])>,
) -> (Vec<Plugin>, Vec<String>) {
    discover_with(dirs, server_timeout, downloaded, gate, None)
}

/// [`discover`] with the load-time gate: for `Some((gated, allowed))`, a plugin folder inside
/// `gated` (or `gated` itself) is read only if it is in `allowed` (matched as named or by
/// canonical path); any other is skipped without being read. Folders outside `gated` are
/// unaffected. With `secrets`, a downloaded plugin's `${VAR}` reads its secret (and a server whose
/// required variable has none is left out, with a note); without, such a variable is empty.
pub fn discover_with(
    dirs: &[PathBuf],
    server_timeout: Duration,
    downloaded: &[PathBuf],
    gate: Option<(PathBuf, &[PathBuf])>,
    secrets: Option<&PluginSecrets>,
) -> (Vec<Plugin>, Vec<String>) {
    let mut plugins = Vec::new();
    let mut problems = Vec::new();
    for root in plugin_folders(dirs) {
        if let Some((gated, allowed)) = &gate {
            // Both checks are needed. A folder that is a link or junction into `gated` resolves
            // outside it when it points elsewhere (`gated/x -> /outside/x`), so only the path as
            // listed shows it is in `gated`; and a `plugin_dirs` entry that reaches `gated`
            // through another path (a link to `gated`, `..`) is only seen by its canonical path.
            let listed_inside = root.starts_with(gated);
            let resolved_inside = matches!(
                (root.canonicalize(), gated.canonicalize()),
                (Ok(root), Ok(gated)) if root.starts_with(&gated)
            );
            let inside = listed_inside || resolved_inside;
            if inside && !allowed.iter().any(|folder| same_folder(folder, &root)) {
                continue;
            }
        }
        // An agent-installed folder is downloaded whatever the caller passed.
        let is_downloaded =
            downloaded.iter().any(|folder| same_folder(folder, &root)) || agent_installed(&root);
        match load(&root, server_timeout, is_downloaded, secrets) {
            Ok((plugin, mut notes)) => {
                problems.append(&mut notes);
                if plugins.iter().any(|p: &Plugin| p.name == plugin.name) {
                    problems.push(format!(
                        "plugin {} at {} is ignored: the name is already used",
                        plugin.name,
                        root.display()
                    ));
                } else {
                    plugins.push(plugin);
                }
            }
            Err(error) => problems.push(format!("plugin at {}: {error}", root.display())),
        }
    }
    (plugins, problems)
}

/// The plugin folders [`discover`] would load from `dirs`, in order: each of `dirs` that is a
/// plugin, else its children that are.
pub fn plugin_folders(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for dir in dirs {
        if is_plugin(dir) {
            roots.push(dir.clone());
        } else if let Ok(entries) = std::fs::read_dir(dir) {
            let mut children: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| is_plugin(path))
                .collect();
            children.sort();
            roots.extend(children);
        }
    }
    roots
}

/// The plugin folders under `dirs` that an agent installed ([`agent_installed`]): what the
/// daemon passes as the `downloaded` set until marketplace installs join it.
pub fn agent_installed_folders(dirs: &[PathBuf]) -> Vec<PathBuf> {
    plugin_folders(dirs)
        .into_iter()
        .filter(|folder| agent_installed(folder))
        .collect()
}

fn same_folder(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Whether an agent installed the plugin in `root`: its provenance file records a session. A
/// provenance file that cannot be read or parsed counts as agent-installed, so a damaged record
/// never widens what the plugin may read. The caller adds such folders to the `downloaded` set.
pub fn agent_installed(root: &Path) -> bool {
    let path = root.join(SOURCE_FILE);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return path.exists();
    };
    match serde_json::from_str::<serde_json::Value>(&text) {
        // Anything but an object (`[]`, `null`, `123`) is a damaged record too.
        Ok(value) => value.as_object().is_none_or(|record| {
            record
                .get("session_id")
                .is_some_and(|session| !session.is_null())
        }),
        Err(_) => true,
    }
}

fn is_plugin(dir: &Path) -> bool {
    dir.join(MANIFEST_FILE).is_file() || dir.join(ENTRY_FILE).is_file()
}

/// A path declared in a manifest, resolved inside `root`: relative, no `..`, and no existing
/// component of it a symbolic link or junction. The path need not exist.
pub fn inside(root: &Path, declared: &str) -> Result<PathBuf, String> {
    if declared.starts_with(['/', '\\']) || declared.as_bytes().get(1) == Some(&b':') {
        return Err(format!("{declared}: a path must be relative to the plugin"));
    }
    let mut path = root.to_path_buf();
    let mut checking = true;
    for part in declared.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return Err(format!("{declared}: leaves the plugin folder")),
            // A colon in any part would make `push` restart from a drive on Windows.
            part if part.contains([':', '\0']) => {
                return Err(format!("{declared}: not a valid path"));
            }
            part => path.push(part),
        }
        if checking {
            match std::fs::symlink_metadata(&path) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(format!("{declared}: goes through a link"));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => checking = false,
                Err(error) => return Err(format!("{declared}: {error}")),
            }
        }
    }
    if !path.starts_with(root) {
        return Err(format!("{declared}: leaves the plugin folder"));
    }
    Ok(path)
}

/// The folders declared for `commands` or `agents`: inside the plugin, existing, and folders.
pub(super) fn declared_folders(
    root: &Path,
    declared: &[String],
    notes: &mut Vec<String>,
) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = Vec::new();
    for item in declared {
        match inside(root, item) {
            Ok(path) if path.is_dir() => {
                if !folders.contains(&path) {
                    folders.push(path);
                }
            }
            Ok(_) => notes.push(format!("{item}: is not a folder in the plugin, skipped")),
            Err(error) => notes.push(error),
        }
    }
    folders
}

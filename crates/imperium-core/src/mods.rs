//! UI mods: a `mod.json` manifest and an ES module entry, installed in `<config>/mods/<id>/` or
//! shipped with Imperium in its `mods/` folder. The daemon only reads them; the desktop app runs
//! each in a sandboxed frame, and a bundled mod is off until the user turns it on.

use std::path::{Path, PathBuf};

use imperium_protocol::methods::{ModCommand, ModInfo, ModListResult, ModPanel};
use serde::Deserialize;

/// Largest entry module served.
const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
/// Permissions a mod may ask for; the desktop app enforces them.
const PERMISSIONS: [&str; 5] = [
    "telemetry:read",
    "sessions:read",
    "sessions:select",
    "pets:read",
    "storage",
];
/// Most command-palette commands one mod may add.
const MAX_COMMANDS: usize = 32;
/// Longest command title, in characters.
const MAX_COMMAND_TITLE: usize = 80;

#[derive(Deserialize)]
struct Manifest {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default = "default_entry")]
    entry: String,
    #[serde(default)]
    permissions: Vec<String>,
    /// Asks to run in the app's own window; honoured only for a mod the user trusted at
    /// install (`imperium mods install`).
    #[serde(default)]
    main_context: bool,
    #[serde(default)]
    contributes: Contributes,
}

#[derive(Deserialize, Default)]
struct Contributes {
    #[serde(default)]
    panels: Vec<Panel>,
    #[serde(default)]
    commands: Vec<Command>,
}

#[derive(Deserialize)]
struct Command {
    id: String,
    title: String,
}

/// The manifest's commands, checked: at most [`MAX_COMMANDS`], each with a unique id of letters,
/// digits, `.`, `_` and `-` (at most 64, the palette names it `mod:<mod>:<id>`) and a title of
/// 1 to [`MAX_COMMAND_TITLE`] characters on one line.
fn commands(declared: Vec<Command>) -> Result<Vec<ModCommand>, String> {
    if declared.len() > MAX_COMMANDS {
        return Err(format!("at most {MAX_COMMANDS} commands"));
    }
    let mut commands: Vec<ModCommand> = Vec::with_capacity(declared.len());
    for command in declared {
        let id_ok = !command.id.is_empty()
            && command.id.len() <= 64
            && command
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
        if !id_ok {
            return Err(format!(
                "command id {:?}: use 1-64 letters, digits, '.', '_' or '-'",
                command.id
            ));
        }
        let title = command.title.trim();
        if title.is_empty()
            || title.chars().count() > MAX_COMMAND_TITLE
            || title.chars().any(char::is_control)
        {
            return Err(format!(
                "command {}: its title must be 1-{MAX_COMMAND_TITLE} characters on one line",
                command.id
            ));
        }
        if commands.iter().any(|known| known.id == command.id) {
            return Err(format!("command {} is declared twice", command.id));
        }
        commands.push(ModCommand {
            id: command.id,
            title: title.to_string(),
        });
    }
    Ok(commands)
}

#[derive(Deserialize)]
struct Panel {
    id: String,
    title: String,
    #[serde(default)]
    slot: Option<String>,
}

fn default_entry() -> String {
    "index.js".into()
}

/// Where mods shipped with Imperium may be: the resource folders, then the source tree. Debug
/// builds look in the source tree first, since building the desktop app leaves a copy of
/// `mods/` beside the daemon that goes stale as soon as a mod is rebuilt.
pub(crate) fn bundled_roots() -> Vec<PathBuf> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mods");
    let mut roots = crate::state::bundled_dirs("mods");
    if cfg!(debug_assertions) {
        roots.insert(0, source);
    } else {
        roots.push(source);
    }
    roots
}

/// Every mod in the user's folder, then in the bundled folders. A mod installed by the user wins
/// over a bundled one with the same id; problems are reported per mod.
pub(crate) fn list(user_dir: &Path, bundled: &[PathBuf]) -> ModListResult {
    let mut mods = Vec::new();
    let mut problems = Vec::new();
    let roots =
        std::iter::once((user_dir, false)).chain(bundled.iter().map(|dir| (dir.as_path(), true)));
    for (root, is_bundled) in roots {
        // Ids taken by earlier folders: this one yields to them without complaint.
        let taken: Vec<String> = mods.iter().map(|m: &ModInfo| m.id.clone()).collect();
        let mut dirs: Vec<_> = std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.join("mod.json").is_file())
            .collect();
        dirs.sort();
        for dir in dirs {
            match load(&dir, is_bundled) {
                // An installed mod lives in the folder named for its id, the one an approval
                // is keyed to and `imperium mods install` writes: a mod in another folder could
                // otherwise ride on what another folder's id earned.
                Ok(info)
                    if !is_bundled
                        && dir.file_name().and_then(|name| name.to_str())
                            != Some(info.id.as_str()) =>
                {
                    problems.push(format!(
                        "{}: the folder must be named for the mod's id; rename it to {} (a mod \
                         installed by `imperium mods install` already is)",
                        dir.display(),
                        info.id
                    ));
                }
                Ok(info) if taken.contains(&info.id) => {}
                Ok(info) if mods.iter().any(|m: &ModInfo| m.id == info.id) => {
                    problems.push(format!(
                        "{}: the id {} is already used",
                        dir.display(),
                        info.id
                    ));
                }
                Ok(info) => mods.push(info),
                Err(error) => problems.push(format!("{}: {error}", dir.display())),
            }
        }
    }
    ModListResult { mods, problems }
}

pub(crate) fn load(dir: &Path, bundled: bool) -> Result<ModInfo, String> {
    let manifest: Manifest = serde_json::from_str(
        &std::fs::read_to_string(dir.join("mod.json")).map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("mod.json: {error}"))?;
    if let Some(unknown) = manifest
        .permissions
        .iter()
        .find(|permission| !PERMISSIONS.contains(&permission.as_str()))
    {
        return Err(format!("unknown permission {unknown}"));
    }
    let entry = Path::new(&manifest.entry);
    if entry
        .components()
        .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err("entry must be a path inside the mod folder".into());
    }
    let path = dir.join(entry);
    let size = std::fs::metadata(&path)
        .map_err(|error| format!("{}: {error}", manifest.entry))?
        .len();
    if size > MAX_SOURCE_BYTES {
        return Err(format!("{} is larger than 2 MiB", manifest.entry));
    }
    let source = std::fs::read_to_string(&path).map_err(|error| error.to_string())?;
    let commands = commands(manifest.contributes.commands)?;
    Ok(ModInfo {
        name: manifest.name.unwrap_or_else(|| manifest.id.clone()),
        id: manifest.id,
        version: manifest.version.unwrap_or_default(),
        permissions: manifest.permissions,
        panels: manifest
            .contributes
            .panels
            .into_iter()
            .map(|panel| ModPanel {
                id: panel.id,
                title: panel.title,
                slot: panel.slot,
            })
            .collect(),
        installed_from: (!bundled)
            .then(|| crate::extension_install::read_source(dir))
            .flatten(),
        opt_in: false,
        modified: false,
        main_context: manifest.main_context,
        trusted: false,
        commands,
        sha256: None,
        bundled,
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mods_load_with_their_panels_and_bad_ones_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("tokens-per-dollar");
        std::fs::create_dir_all(&good).unwrap();
        std::fs::write(
            good.join("mod.json"),
            r#"{"id": "tokens-per-dollar", "permissions": ["telemetry:read"],
                "contributes": {"panels": [{"id": "tpd", "title": "Tokens / $", "slot": "sidebar.right"}]}}"#,
        )
        .unwrap();
        std::fs::write(good.join("index.js"), "export default 1;").unwrap();
        let bad = dir.path().join("bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(
            bad.join("mod.json"),
            r#"{"id": "bad", "permissions": ["fs:write"]}"#,
        )
        .unwrap();
        let escape = dir.path().join("escape");
        std::fs::create_dir_all(&escape).unwrap();
        std::fs::write(
            escape.join("mod.json"),
            r#"{"id": "escape", "entry": "../x.js"}"#,
        )
        .unwrap();

        let listing = list(dir.path(), &[]);
        assert_eq!(listing.mods.len(), 1);
        let info = &listing.mods[0];
        assert_eq!(info.name, "tokens-per-dollar");
        assert_eq!(info.panels[0].title, "Tokens / $");
        assert_eq!(info.panels[0].slot.as_deref(), Some("sidebar.right"));
        assert_eq!(info.source, "export default 1;");
        assert_eq!(listing.problems.len(), 2, "{:?}", listing.problems);
        assert!(!info.bundled);
        assert!(list(&dir.path().join("missing"), &[]).mods.is_empty());
    }

    #[test]
    fn an_installed_mod_must_sit_in_the_folder_named_for_its_id() {
        let config = tempfile::tempdir().unwrap();
        write_mod(config.path(), "demo", "demo", "right");
        write_mod(config.path(), "other-name", "also-demo", "wrong folder");
        let listing = list(config.path(), &[]);
        let ids: Vec<_> = listing.mods.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["demo"]);
        assert_eq!(listing.problems.len(), 1, "{:?}", listing.problems);
        assert!(
            listing.problems[0].contains("rename it to also-demo"),
            "{:?}",
            listing.problems
        );
        // Bundled mods are not held to it.
        let shipped = tempfile::tempdir().unwrap();
        write_mod(shipped.path(), "any-folder", "any-id", "bundled");
        let listing = list(config.path(), &[shipped.path().to_path_buf()]);
        assert!(listing.mods.iter().any(|m| m.id == "any-id" && m.bundled));
    }

    #[test]
    fn commands_are_listed_and_bad_ones_refuse_the_mod() {
        let dir = tempfile::tempdir().unwrap();
        let write = |folder: &str, commands: serde_json::Value| {
            let path = dir.path().join(folder);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(
                path.join("mod.json"),
                serde_json::json!({"id": folder, "contributes": {"commands": commands}})
                    .to_string(),
            )
            .unwrap();
            std::fs::write(path.join("index.js"), "export default 1;").unwrap();
        };
        write(
            "good",
            serde_json::json!([{"id": "count.reset", "title": "  Reset the count "}]),
        );
        write(
            "bad-id",
            serde_json::json!([{"id": "has space", "title": "x"}]),
        );
        write("no-title", serde_json::json!([{"id": "x", "title": " "}]));
        write(
            "twice",
            serde_json::json!([{"id": "x", "title": "a"}, {"id": "x", "title": "b"}]),
        );
        write(
            "two-lines",
            serde_json::json!([{"id": "x", "title": "a\nb"}]),
        );
        let many: Vec<_> = (0..=MAX_COMMANDS)
            .map(|n| serde_json::json!({"id": format!("c{n}"), "title": "t"}))
            .collect();
        write("too-many", serde_json::Value::Array(many));

        let listing = list(dir.path(), &[]);
        let ids: Vec<_> = listing.mods.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["good"], "{:?}", listing.problems);
        assert_eq!(
            listing.mods[0].commands,
            [ModCommand {
                id: "count.reset".into(),
                title: "Reset the count".into()
            }]
        );
        assert_eq!(listing.problems.len(), 5, "{:?}", listing.problems);
        // A mod without commands lists none, and no hash until an approval vouches for one.
        write("plain", serde_json::json!([]));
        let plain = load(&dir.path().join("plain"), false).unwrap();
        assert!(plain.commands.is_empty());
        assert!(plain.sha256.is_none());
    }

    #[test]
    fn the_session_select_permission_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("picker");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("mod.json"),
            r#"{"id": "picker", "permissions": ["sessions:read", "sessions:select"]}"#,
        )
        .unwrap();
        std::fs::write(root.join("index.js"), "x").unwrap();
        let loaded = load(&root, false).unwrap();
        assert_eq!(loaded.permissions, ["sessions:read", "sessions:select"]);
    }

    fn write_mod(root: &Path, folder: &str, id: &str, source: &str) {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("mod.json"),
            format!(r#"{{"id": "{id}", "permissions": ["pets:read", "storage"]}}"#),
        )
        .unwrap();
        std::fs::write(dir.join("index.js"), source).unwrap();
    }

    #[test]
    fn installed_mods_win_over_bundled_ones_and_bundled_are_flagged() {
        let config = tempfile::tempdir().unwrap();
        let shipped = tempfile::tempdir().unwrap();
        let beside = tempfile::tempdir().unwrap();
        write_mod(config.path(), "nursery", "nursery", "installed");
        write_mod(shipped.path(), "nursery", "nursery", "bundled");
        write_mod(shipped.path(), "extra", "extra", "bundled extra");
        write_mod(beside.path(), "extra", "extra", "same id, other root");

        let roots = [shipped.path().to_path_buf(), beside.path().to_path_buf()];
        let listing = list(config.path(), &roots);
        assert!(listing.problems.is_empty(), "{:?}", listing.problems);
        let ids: Vec<_> = listing.mods.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["nursery", "extra"]);
        assert_eq!(listing.mods[0].source, "installed");
        assert!(!listing.mods[0].bundled);
        assert_eq!(listing.mods[1].source, "bundled extra");
        assert!(listing.mods[1].bundled);
        assert_eq!(listing.mods[1].permissions, ["pets:read", "storage"]);
    }
}

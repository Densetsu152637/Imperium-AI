//! Which folders an environment may never be given, whoever asks and whatever a rule says: the
//! filesystem root, the user's home folder (or any folder holding it), system folders, the
//! stores of credentials and sign-ins, and the daemon's own data. A folder is checked as given
//! and again as it resolves, so a link cannot lead round the list.

use std::path::{Path, PathBuf};

use imperium_policy::permissions::{home_dir, refused_access, refused_write};

use crate::state::DaemonState;

/// How a listed path blocks a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Block {
    /// The folder is the path, inside it, or holds it.
    Around,
    /// The folder is the path or holds it (a folder inside it is fine).
    Holding,
}

/// A path no environment may reach, and why.
#[derive(Debug, Clone)]
pub(super) struct Protected {
    path: PathBuf,
    block: Block,
    why: &'static str,
}

/// Folders under the home folder that keep credentials, sign-ins or keys. Both separators'
/// spellings are covered by comparing folded paths.
const CREDENTIAL_STORES: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".docker",
    ".azure",
    ".password-store",
    ".config/gcloud",
    ".config/gh",
    ".config/op",
    ".mozilla",
    ".config/google-chrome",
    ".config/chromium",
    "Library/Keychains",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Firefox",
    "AppData/Roaming/gnupg",
    "AppData/Roaming/Mozilla/Firefox",
    "AppData/Roaming/Microsoft/Credentials",
    "AppData/Roaming/Microsoft/Protect",
    "AppData/Roaming/Microsoft/Vault",
    "AppData/Local/Microsoft/Credentials",
    "AppData/Local/Microsoft/Vault",
    "AppData/Local/Microsoft/Edge/User Data",
    "AppData/Local/Google/Chrome/User Data",
];

/// System folders, as absolute POSIX paths; `std::env` names the Windows ones.
const SYSTEM_FOLDERS: &[&str] = &[
    "/etc",
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/boot",
    "/dev",
    "/proc",
    "/sys",
    "/root",
    "/System",
    "/Library",
    "/private/etc",
];

const WINDOWS_SYSTEM_VARIABLES: &[&str] = &[
    "SystemRoot",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramData",
];

/// Everything this daemon refuses to put in an environment.
pub(super) fn protected(state: &DaemonState) -> Vec<Protected> {
    let mut list = Vec::new();
    let mut add = |path: PathBuf, block, why| list.push(Protected { path, block, why });
    if let Some(home) = home_dir() {
        let home = PathBuf::from(home);
        for store in CREDENTIAL_STORES {
            add(
                home.join(store),
                Block::Around,
                "it keeps credentials, keys or sign-ins",
            );
        }
        add(
            home,
            Block::Holding,
            "it is the home folder, which holds credentials and every other project",
        );
    }
    for system in SYSTEM_FOLDERS {
        add(
            PathBuf::from(system),
            Block::Around,
            "it is a system folder",
        );
    }
    for name in WINDOWS_SYSTEM_VARIABLES {
        if let Some(path) = std::env::var_os(name) {
            add(PathBuf::from(path), Block::Around, "it is a system folder");
        }
    }
    let own = "it holds Imperium's own configuration, data or memory";
    add(state.paths().config_dir().to_path_buf(), Block::Around, own);
    add(state.paths().data_dir().to_path_buf(), Block::Around, own);
    add(state.workspaces_root(), Block::Around, own);
    list
}

/// Why `folder` may not join an environment, or `None` when nothing in `list`, the filesystem
/// root or the daemon's refused-path lists stands in the way. `folder` is checked as given and
/// as `resolved`.
pub(super) fn refusal(folder: &str, resolved: &Path, list: &[Protected]) -> Option<String> {
    [Path::new(folder), resolved]
        .into_iter()
        .find_map(|path| refusal_of(path, list))
}

fn refusal_of(path: &Path, list: &[Protected]) -> Option<String> {
    let key = fold(path);
    if path.parent().is_none() || key.is_empty() || key.ends_with(':') {
        return Some("it is a filesystem root".into());
    }
    for entry in list {
        let blocked = fold(&entry.path);
        let holding = within(&blocked, &key);
        let inside = within(&key, &blocked);
        if holding || (inside && entry.block == Block::Around) {
            return Some(format!(
                "{} is refused: {} ({})",
                path.display(),
                entry.why,
                entry.path.display()
            ));
        }
    }
    let shown = path.display().to_string().replace('\\', "/");
    if refused_access(&shown) || refused_write(&shown) {
        return Some(format!(
            "{} is refused: the daemon keeps file tools out of it",
            path.display()
        ));
    }
    None
}

/// A path as compared: `/` separators, no `\\?\` prefix, no trailing `/`, folded to lower case
/// where file names are.
fn fold(path: &Path) -> String {
    let text = path.display().to_string().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text);
    let text = text.trim_end_matches('/');
    if cfg!(any(windows, target_os = "macos")) {
        text.to_lowercase()
    } else {
        text.to_string()
    }
}

/// Whether `inner` is `outer` or lies under it.
fn within(inner: &str, outer: &str) -> bool {
    inner == outer
        || inner
            .strip_prefix(outer)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether two folder spellings name the same folder.
pub(super) fn same_folder(one: &str, other: &str) -> bool {
    fold(Path::new(one)) == fold(Path::new(other))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, block: Block) -> Protected {
        Protected {
            path: PathBuf::from(path),
            block,
            why: "because",
        }
    }

    fn refused(folder: &str, list: &[Protected]) -> bool {
        refusal(folder, Path::new(folder), list).is_some()
    }

    #[test]
    fn a_protected_folder_is_refused_with_what_is_inside_and_what_holds_it() {
        let list = [
            entry("/h/u/.ssh", Block::Around),
            entry("/h/u", Block::Holding),
        ];
        assert!(refused("/h/u/.ssh", &list), "the folder itself");
        assert!(refused("/h/u/.ssh/keys", &list), "inside it");
        assert!(refused("/h/u", &list), "the home folder holds it");
        assert!(refused("/h", &list), "so does the folder above");
        assert!(!refused("/h/u/project", &list), "a project inside home");
        assert!(
            !refused("/h/u/.sshfs", &list),
            "a sibling that only shares a prefix"
        );
    }

    #[test]
    fn the_filesystem_root_is_refused() {
        let root = if cfg!(windows) { r"C:\" } else { "/" };
        assert!(refused(root, &[]));
    }

    #[test]
    fn spellings_of_one_folder_are_the_same_folder() {
        assert!(same_folder("/a/b/", "/a/b"));
        assert!(same_folder(r"\\?\C:\a\b", r"C:\a\b"));
        assert!(!same_folder("/a/b", "/a/bc"));
    }

    #[test]
    fn a_link_is_judged_by_where_it_leads() {
        let list = [entry("/secret", Block::Around)];
        assert!(refusal("/project/link", Path::new("/secret/inside"), &list).is_some());
        assert!(refusal("/project/link", Path::new("/project/real"), &list).is_none());
    }
}

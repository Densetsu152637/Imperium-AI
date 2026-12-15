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
    /// A folder inside which `path` blocks nothing (the user's own home, inside the folder of
    /// everyone's homes).
    except: Vec<PathBuf>,
}

/// Folders under the home folder that keep credentials, sign-ins or keys. Both separators'
/// spellings are covered by comparing folded paths.
const CREDENTIAL_STORES: &[&str] = &[
    ".ssh",
    ".claude",
    ".codex",
    ".cargo",
    ".config",
    ".local/share/keyrings",
    "AppData/Roaming",
    "AppData/Local/Packages",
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

/// The user's home folder: `USERPROFILE` first on Windows (`HOME` may be an MSYS path there).
fn home_folder() -> Option<PathBuf> {
    let profile = std::env::var("USERPROFILE")
        .ok()
        .filter(|p| !p.trim().is_empty());
    let home = if cfg!(windows) {
        profile.or_else(home_dir)
    } else {
        home_dir()
    };
    home.map(PathBuf::from)
}

/// The entries that follow from the home folder: the credential stores, the home folder itself
/// and every other user's home folder (its siblings).
fn home_entries(home: &Path) -> Vec<Protected> {
    let entry = |path: PathBuf, block, why, except| Protected {
        path,
        block,
        why,
        except,
    };
    let mut list: Vec<Protected> = CREDENTIAL_STORES
        .iter()
        .map(|store| {
            entry(
                home.join(store),
                Block::Around,
                "it keeps credentials, keys or sign-ins",
                Vec::new(),
            )
        })
        .collect();
    list.push(entry(
        home.to_path_buf(),
        Block::Holding,
        "it is the home folder, which holds credentials and every other project",
        Vec::new(),
    ));
    if let Some(homes) = home.parent().filter(|parent| parent.parent().is_some()) {
        list.push(entry(
            homes.to_path_buf(),
            Block::Around,
            "it is another user's home folder",
            vec![home.to_path_buf()],
        ));
    }
    list
}

/// The system folders.
fn system_entries() -> Vec<Protected> {
    let system = |path: PathBuf| Protected {
        path,
        block: Block::Around,
        why: "it is a system folder",
        except: Vec::new(),
    };
    SYSTEM_FOLDERS
        .iter()
        .map(|folder| system(PathBuf::from(folder)))
        .chain(
            WINDOWS_SYSTEM_VARIABLES
                .iter()
                .filter_map(std::env::var_os)
                .map(|path| system(PathBuf::from(path))),
        )
        .collect()
}

/// Everything this daemon refuses to put in an environment. Each path is listed as written and,
/// where it exists, as it resolves, so a junction or symlink on the way (a profile moved behind
/// a link, `/var` for `/private/var`) cannot hide it.
pub(super) fn protected(state: &DaemonState) -> Vec<Protected> {
    let own = "it holds Imperium's own configuration, data or memory";
    let daemon = [
        state.paths().config_dir().to_path_buf(),
        state.paths().data_dir().to_path_buf(),
        state.workspaces_root(),
    ]
    .into_iter()
    .map(|path| Protected {
        path,
        block: Block::Around,
        why: own,
        except: Vec::new(),
    });
    let listed: Vec<Protected> = home_folder()
        .map(|home| home_entries(&home))
        .into_iter()
        .flatten()
        .chain(system_entries())
        .chain(daemon)
        .collect();
    with_resolved(listed)
}

/// `listed` and, for each entry that exists, the copy that names where it resolves to. Every
/// copy keeps the exceptions of both spellings, so a candidate given one way and resolved the
/// other is judged alike (a home folder that is itself a link).
fn with_resolved(listed: Vec<Protected>) -> Vec<Protected> {
    let with_both = |entry: &Protected| {
        let mut except = entry.except.clone();
        except.extend(
            entry
                .except
                .iter()
                .filter_map(|path| path.canonicalize().ok()),
        );
        except
    };
    let resolved: Vec<Protected> = listed
        .iter()
        .filter_map(|entry| {
            let real = entry.path.canonicalize().ok()?;
            Some(Protected {
                path: PathBuf::from(plain(&real.display().to_string())),
                except: with_both(entry),
                ..entry.clone()
            })
        })
        .collect();
    let written = listed.into_iter().map(|entry| Protected {
        except: with_both(&entry),
        ..entry
    });
    written.chain(resolved).collect()
}

/// `text` without the `\\?\` prefix a resolved Windows path carries: `\\?\C:\a` is `C:\a`
/// and `\\?\UNC\server\share` is `\\\\server\share`, never a relative path.
pub(super) fn plain(text: &str) -> String {
    if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(text).to_string()
    }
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
        let excepted = entry.except.iter().any(|keep| within(&key, &fold(keep)));
        if !excepted && (holding || (inside && entry.block == Block::Around)) {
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
    let text = plain(&path.display().to_string()).replace('\\', "/");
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
            except: Vec::new(),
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

    #[test]
    fn credential_stores_and_other_homes_are_refused_but_a_project_in_home_is_not() {
        let list = home_entries(Path::new("/home/me"));
        for refused in [
            "/home/me/.ssh",
            "/home/me/.claude",
            "/home/me/.cargo/registry",
            "/home/me/.config",
            "/home/me/AppData/Roaming/x",
            "/home/me",
            "/home",
            "/home/other",
            "/home/other/project",
        ] {
            assert!(refused_by(refused, &list), "{refused}");
        }
        for allowed in ["/home/me/project", "/home/me/code/app"] {
            assert!(!refused_by(allowed, &list), "{allowed}");
        }
    }

    fn refused_by(folder: &str, list: &[Protected]) -> bool {
        refusal(folder, Path::new(folder), list).is_some()
    }

    #[test]
    fn system_folders_are_refused() {
        let list = system_entries();
        let probe = if cfg!(windows) {
            std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())
        } else {
            "/etc".into()
        };
        assert!(refused_by(&probe, &list), "{probe}");
        assert!(refused_by(&format!("{probe}/sub"), &list));
    }

    #[test]
    fn a_unc_path_stays_absolute_and_is_not_confused_with_a_local_one() {
        assert_eq!(plain(r"\\?\UNC\srv\share\d"), r"\\srv\share\d");
        assert_eq!(plain(r"\\?\C:\a"), r"C:\a");
        assert_eq!(plain("/a/b"), "/a/b");
        assert!(same_folder(r"\\?\UNC\srv\share\d", r"\\srv\share\d"));
    }

    #[test]
    fn a_home_that_is_a_link_does_not_refuse_its_own_projects() {
        let dir = tempfile::tempdir().unwrap();
        let (real, others) = (dir.path().join("real"), dir.path().join("users"));
        std::fs::create_dir_all(real.join("project")).unwrap();
        std::fs::create_dir_all(&others).unwrap();
        let home = others.join("me");
        make_link(&real, &home);
        let both = with_resolved(home_entries(&home));
        let written = home.join("project");
        let real_project = written.canonicalize().unwrap();
        assert!(refusal(&written.display().to_string(), &real_project, &both).is_none());
        assert!(refusal(&real_project.display().to_string(), &real_project, &both).is_none());
        let stranger = others.join("other");
        std::fs::create_dir_all(&stranger).unwrap();
        assert!(refusal(&stranger.display().to_string(), &stranger, &both).is_some());
    }

    fn make_link(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
}

//! The places a throwaway copy or a read grant must never touch, and the checks that keep a run
//! away from them. Every path is canonicalised first (links and `..` resolved, Windows short
//! names expanded) and compared by whole components.

use std::{
    ffi::OsString,
    io,
    path::{Component, Path, PathBuf},
};

use imperium_api::glob::exact;
use imperium_policy::permissions::{floor_path_patterns, refused_access};

use crate::{
    SandboxError,
    fsx::Dir,
    walk::{FileSlot, Visitor, walk_on},
};

/// Whether this host compares file names without regard to case.
pub(crate) const FOLDS_CASE: bool = cfg!(any(windows, target_os = "macos"));

/// The host folders the sandbox keeps away from a command, as the caller knows them.
#[derive(Clone, Debug, Default)]
pub struct HostPaths {
    /// The user's home folder.
    pub home: Option<PathBuf>,
    /// The system's temporary folder.
    pub temp: PathBuf,
    /// Imperium's configuration folder (`<config>`).
    pub config: PathBuf,
    /// Imperium's data folder (`<data>`).
    pub data: PathBuf,
    /// The folder the throwaway run folders live in.
    pub sandbox_root: PathBuf,
    /// The runtime folder (`$XDG_RUNTIME_DIR`), where the system has one.
    pub runtime_dir: Option<PathBuf>,
    /// Any further folder the caller keeps out of reach.
    pub extra: Vec<PathBuf>,
}

impl HostPaths {
    /// The host's home, temporary and runtime folders, with the folders the caller knows.
    #[must_use]
    pub fn from_environment(config: PathBuf, data: PathBuf, sandbox_root: PathBuf) -> Self {
        Self {
            home: std::env::home_dir(),
            temp: std::env::temp_dir(),
            config,
            data,
            sandbox_root,
            runtime_dir: std::env::var_os("XDG_RUNTIME_DIR")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from),
            extra: Vec::new(),
        }
    }

    /// The home folder's credential folders.
    fn credential_dirs(&self) -> Vec<PathBuf> {
        let Some(home) = &self.home else {
            return Vec::new();
        };
        [
            ".ssh",
            ".aws",
            ".config/gcloud",
            ".azure",
            ".kube",
            ".docker",
            ".gnupg",
            ".config/gh",
            ".password-store",
            ".local/share/keyrings",
        ]
        .iter()
        .map(|part| home.join(part))
        .collect()
    }

    /// The folders no workspace may be, contain or lie inside, and no read grant may be, contain
    /// or lie inside, besides the home folder itself.
    fn protected(&self) -> Vec<(&'static str, PathBuf)> {
        let mut out: Vec<(&'static str, PathBuf)> = self
            .credential_dirs()
            .into_iter()
            .map(|dir| ("a credential folder", dir))
            .collect();
        out.push(("Imperium's configuration folder", self.config.clone()));
        out.push(("Imperium's data folder", self.data.clone()));
        out.push(("the sandbox's run folders", self.sandbox_root.clone()));
        if let Some(runtime) = &self.runtime_dir {
            out.push(("the runtime folder", runtime.clone()));
        }
        out.extend(
            self.extra
                .iter()
                .map(|dir| ("a folder kept out of reach", dir.clone())),
        );
        out
    }
}

/// The canonical form of a path that may not exist yet: the nearest existing ancestor
/// canonicalised, the missing rest appended.
pub(crate) fn resolve(path: &Path) -> PathBuf {
    let mut existing = path;
    let mut missing: Vec<OsString> = Vec::new();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(existing) {
            let mut resolved = simplify(canonical);
            for name in missing.into_iter().rev() {
                resolved.push(name);
            }
            return resolved;
        }
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                missing.push(name.to_owned());
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// `std::fs::canonicalize`, with Windows' verbatim prefix removed.
pub(crate) fn canonical(path: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(path).map(simplify)
}

/// A path without Windows' `\\?\` prefix where the plain form says the same.
pub(crate) fn simplify(path: PathBuf) -> PathBuf {
    if !cfg!(windows) {
        return path;
    }
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        let mut chars = rest.chars();
        if let (Some(letter), Some(':')) = (chars.next(), chars.next())
            && letter.is_ascii_alphabetic()
        {
            return PathBuf::from(rest);
        }
    }
    path
}

/// A path as a list of comparable components.
pub(crate) fn key(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|part| match part {
            Component::CurDir => None,
            other => {
                let text = other.as_os_str().to_string_lossy().into_owned();
                Some(if FOLDS_CASE {
                    text.to_lowercase()
                } else {
                    text
                })
            }
        })
        .collect()
}

/// Whether `child` is `parent` or lies inside it.
pub(crate) fn within(child: &[String], parent: &[String]) -> bool {
    child.len() >= parent.len() && child[..parent.len()] == *parent
}

fn refuse_workspace(path: &Path, reason: impl Into<String>) -> SandboxError {
    SandboxError::WorkspaceRefused {
        path: path.to_path_buf(),
        reason: reason.into(),
    }
}

/// Checks `--workspace` after canonicalising it, and returns the canonical form. It is refused
/// when it is or contains the home folder or the system temporary folder (a project under either
/// is fine), or is, contains or lies inside a credential folder, `<config>`, `<data>`, the
/// runtime folder or the sandbox root.
///
/// # Errors
///
/// [`SandboxError::WorkspaceRefused`] with the reason, or an I/O error when the folder does not
/// exist or is not a folder.
pub fn check_workspace(host: &HostPaths, workspace: &Path) -> Result<PathBuf, SandboxError> {
    let canonical = canonical(workspace).map_err(|error| {
        SandboxError::io(
            format!("reading the workspace {}", workspace.display()),
            error,
        )
    })?;
    if !canonical.is_dir() {
        return Err(refuse_workspace(&canonical, "it is not a folder"));
    }
    if refused_access(&canonical.to_string_lossy()) {
        return Err(refuse_workspace(
            &canonical,
            "it lies inside a folder the safety floor keeps agents out of",
        ));
    }
    let ws = key(&canonical);
    let contains_or_is = |folder: &Path| within(&key(&resolve(folder)), &ws);
    if let Some(home) = &host.home
        && contains_or_is(home)
    {
        return Err(refuse_workspace(
            &canonical,
            "it is or contains the home folder",
        ));
    }
    if contains_or_is(&host.temp) {
        return Err(refuse_workspace(
            &canonical,
            "it is or contains the system temporary folder",
        ));
    }
    for (what, folder) in host.protected() {
        let folder = key(&resolve(&folder));
        if folder.is_empty() {
            continue;
        }
        if within(&ws, &folder) || within(&folder, &ws) {
            return Err(refuse_workspace(
                &canonical,
                format!("it is, contains or lies inside {what}"),
            ));
        }
    }
    Ok(canonical)
}

/// Whether a file name matches one of the safety floor's secret patterns.
pub(crate) fn is_secret_name(name: &str) -> bool {
    floor_path_patterns()
        .iter()
        .any(|pattern| exact(pattern, name, FOLDS_CASE))
}

/// Checks a read grant after canonicalising it, and returns the canonical form. It is refused
/// when it is, contains or lies inside the home folder itself, a credential folder, `<config>`,
/// `<data>`, the runtime folder or the sandbox root, or names a secret file or folder.
///
/// # Errors
///
/// [`SandboxError::GrantRefused`] with the reason, or an I/O error when the path does not exist.
pub fn check_read_grant(host: &HostPaths, grant: &Path) -> Result<PathBuf, SandboxError> {
    let canonical = canonical(grant).map_err(|error| {
        SandboxError::io(format!("reading the grant {}", grant.display()), error)
    })?;
    let refuse = |reason: String| SandboxError::GrantRefused {
        path: canonical.clone(),
        reason,
    };
    let path = key(&canonical);
    if let Some(home) = &host.home {
        let home = key(&resolve(home));
        // The home folder itself, or a folder holding it; folders inside it are fine.
        if within(&home, &path) {
            return Err(refuse("it is or contains the home folder".to_owned()));
        }
    }
    for (what, folder) in host.protected() {
        let folder = key(&resolve(&folder));
        if folder.is_empty() {
            continue;
        }
        if within(&path, &folder) || within(&folder, &path) {
            return Err(refuse(format!("it is, contains or lies inside {what}")));
        }
    }
    if refused_access(&canonical.to_string_lossy()) {
        return Err(refuse(
            "it lies inside a folder the safety floor keeps agents out of".to_owned(),
        ));
    }
    for part in canonical.components() {
        if let Component::Normal(name) = part
            && is_secret_name(&name.to_string_lossy())
        {
            return Err(refuse(format!(
                "{} is a name the safety floor guards as a secret",
                name.to_string_lossy()
            )));
        }
    }
    // A folder inside home may hold a credential file or folder (a tool chain's own
    // `credentials.toml`, a keyring): look inside before granting it.
    let inside_home = host
        .home
        .as_ref()
        .is_some_and(|home| within(&path, &key(&resolve(home))));
    if inside_home {
        let protected: Vec<Vec<String>> = host
            .protected()
            .into_iter()
            .map(|(_, folder)| key(&resolve(&folder)))
            .filter(|folder| !folder.is_empty())
            .collect();
        let problem = scan_grant(&canonical, protected, None)?;
        if let Some(problem) = problem {
            return Err(refuse(problem));
        }
    }
    Ok(canonical)
}

/// Looks through the grant at `base`; `device` is the device it counts as being on (the folder's
/// own when none is given). Returns why it must be refused, if it must.
fn scan_grant(
    base: &Path,
    protected: Vec<Vec<String>>,
    device: Option<Option<u64>>,
) -> Result<Option<String>, SandboxError> {
    let mut scan = GrantScan {
        base,
        protected,
        entries: 0,
        problem: None,
    };
    let root = Dir::open_root(base).map_err(|error| {
        SandboxError::io(format!("opening the grant {}", base.display()), error)
    })?;
    let device = device.unwrap_or_else(|| root.device());
    walk_on(&root, device, &None, &mut scan)?;
    Ok(scan.problem)
}

/// The most entries, and the deepest folder nesting, a grant inside home is looked through.
const GRANT_MAX_ENTRIES: usize = 20_000;
const GRANT_MAX_DEPTH: usize = 16;

/// Looks through a grant for secret names and credential folders, without following links.
struct GrantScan<'a> {
    base: &'a Path,
    protected: Vec<Vec<String>>,
    entries: usize,
    problem: Option<String>,
}

impl GrantScan<'_> {
    fn note(&mut self, rel: &str, is_dir: bool) -> bool {
        self.entries += 1;
        if self.problem.is_some() {
            return false;
        }
        let name = rel.rsplit('/').next().unwrap_or(rel);
        if crate::copy::is_secret(name) {
            self.problem = Some(format!("it holds {rel}, a name the safety floor guards"));
        } else if self.entries > GRANT_MAX_ENTRIES {
            self.problem = Some("it holds too many entries to check".to_owned());
        } else if is_dir {
            if rel.matches('/').count() >= GRANT_MAX_DEPTH {
                self.problem = Some("it nests too deep to check".to_owned());
            } else {
                let mut here = self.base.to_path_buf();
                here.extend(rel.split('/'));
                let here = key(&here);
                if self.protected.iter().any(|folder| within(&here, folder)) {
                    self.problem = Some(format!("it holds {rel}, a folder kept out of reach"));
                }
            }
        }
        self.problem.is_none()
    }
}

impl Visitor for GrantScan<'_> {
    fn dir(&mut self, rel: &str) -> Result<bool, SandboxError> {
        Ok(self.note(rel, true))
    }
    fn file(&mut self, rel: &str, _slot: &FileSlot<'_>) -> Result<(), SandboxError> {
        self.note(rel, false);
        Ok(())
    }
    fn link(&mut self, rel: &str, _target: Option<String>) -> Result<(), SandboxError> {
        self.note(rel, false);
        Ok(())
    }
    fn special(&mut self, rel: &str, what: &'static str) -> Result<(), SandboxError> {
        self.note(rel, false);
        // What lies behind a mount point cannot be looked through: fail closed.
        if what == "mount_point" && self.problem.is_none() {
            self.problem = Some(format!("{rel} is a mount point, which it cannot check"));
        }
        Ok(())
    }
    fn unreadable(&mut self, rel: &str, _error: &io::Error) -> Result<(), SandboxError> {
        // An entry that cannot be read cannot be vouched for: fail closed.
        if self.problem.is_none() {
            self.problem = Some(format!("{rel} cannot be read to check it"));
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_mount_point_under_a_home_grant_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("bin")).unwrap();
        std::fs::write(dir.path().join("bin/tool"), "x").unwrap();
        let base = canonical(dir.path()).unwrap();
        // On its own device the grant is fine.
        assert_eq!(scan_grant(&base, Vec::new(), None).unwrap(), None);
        // With every entry on another device than the root, the folder is a mount point.
        let elsewhere = Some(Some(u64::MAX));
        let problem = scan_grant(&base, Vec::new(), elsewhere).unwrap();
        assert!(problem.is_some_and(|text| text.contains("mount point")));
    }

    #[test]
    fn an_unreadable_folder_under_a_home_grant_is_refused() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let hidden = dir.path().join("hidden");
        std::fs::create_dir_all(&hidden).unwrap();
        std::fs::write(hidden.join("id_note"), "x").unwrap();
        std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o000)).unwrap();
        // A process that can read it anyway (root) cannot show the case.
        let readable = std::fs::read_dir(&hidden).is_ok();
        let base = canonical(dir.path()).unwrap();
        let problem = scan_grant(&base, Vec::new(), None).unwrap();
        std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o755)).unwrap();
        if !readable {
            assert!(problem.is_some_and(|text| text.contains("cannot be read")));
        }
    }
}

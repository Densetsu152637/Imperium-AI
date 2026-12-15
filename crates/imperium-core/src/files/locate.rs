//! `files.locate`: which of a session's roots a path lies in, and where below it.
//!
//! The path is resolved to its canonical form first (every link followed, so a link that leads
//! out of a root leads out here too), then compared with the canonical paths the roots were
//! recorded with; the root found is opened through the usual identity check. A path that is
//! inside no root of this session, another session's worktree of the same repository included,
//! is refused with the reason. Nothing is read or listed by this call.
//!
//! Before any file system call, the path is checked by its spelling alone: once `.` and `..` are
//! worked out as written, it must lie under a root's folder (as recorded, or in its canonical
//! form). A path that does not is refused without touching the file system, so a crafted path
//! (a UNC name such as `\\host\share\x`) never makes the daemon open a network connection.

use std::io;
use std::path::{Component, Path, PathBuf};

use imperium_protocol::methods::{FileRootKind, FilesLocateResult};

use super::{FileService, FilesError, SessionFiles, names};

/// The canonical form of `path`, which may name something that does not exist yet: the deepest
/// existing folder is canonicalised and the names below it are kept as written (never `..`).
fn resolve(path: &Path) -> Result<PathBuf, FilesError> {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut probe = path.to_path_buf();
    loop {
        match std::fs::canonicalize(&probe) {
            Ok(mut canonical) => {
                canonical.extend(tail.iter().rev());
                return Ok(canonical);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let (Some(name), Some(parent)) = (probe.file_name(), probe.parent()) else {
                    return Err(FilesError::Missing);
                };
                tail.push(name.to_owned());
                probe = parent.to_path_buf();
            }
            Err(error) => return Err(FilesError::Open(error.to_string())),
        }
    }
}

/// `path` with `.` and `..` worked out as written; `None` when `..` climbs above its start.
fn lexical(path: &Path) -> Option<Vec<Component<'_>>> {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                _ => return None,
            },
            other => parts.push(other),
        }
    }
    Some(parts)
}

/// Whether two components name the same thing; case is ignored where the file system usually does.
fn same(a: &Component<'_>, b: &Component<'_>) -> bool {
    if cfg!(any(windows, target_os = "macos")) {
        a.as_os_str().to_string_lossy().to_lowercase()
            == b.as_os_str().to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

/// When `path` lies at or under `base` by spelling alone (no file system call), the number of
/// its components that spell `base`.
fn under_by_spelling(path: &[Component<'_>], base: &Path) -> Option<usize> {
    let base = lexical(base)?;
    (path.len() >= base.len() && path.iter().zip(base.iter()).all(|(a, b)| same(a, b)))
        .then_some(base.len())
}

/// Whether `path` lies at or under `base` by spelling alone.
#[cfg(test)]
fn lexically_under(path: &[Component<'_>], base: &Path) -> bool {
    under_by_spelling(path, base).is_some()
}

pub(super) fn locate(
    service: &FileService,
    files: &SessionFiles,
    given: &str,
) -> Result<(FilesLocateResult, bool), FilesError> {
    if given.contains('\0') {
        return Err(FilesError::BadPath(format!(
            "{given:?} holds a NUL character"
        )));
    }
    let given_path = Path::new(given);
    let absolute = if given_path.is_absolute() {
        given_path.to_path_buf()
    } else {
        // The working folder: the first folder or worktree, else the first root.
        let base = files
            .roots
            .iter()
            .find(|root| root.kind != FileRootKind::Scratch)
            .or_else(|| files.roots.first())
            .ok_or(FilesError::NoRoot(0))?;
        Path::new(&base.folder).join(given_path)
    };
    let canonicals = files.canonicals();
    // By spelling first: nothing outside every root reaches the file system.
    let spelled = lexical(&absolute).ok_or(FilesError::Outside)?;
    // The deepest root the spelling falls under, by the length of its spelling.
    let under = files
        .roots
        .iter()
        .zip(&canonicals)
        .flat_map(|(root, canonical)| {
            [
                under_by_spelling(&spelled, Path::new(&root.folder)),
                canonical
                    .as_ref()
                    .and_then(|canonical| under_by_spelling(&spelled, canonical)),
            ]
        })
        .flatten()
        .max();
    let Some(root_length) = under else {
        return Err(FilesError::BadPath(format!(
            "{given:?} is not inside any folder of this session (another session's worktree \
             or a place outside its folders is not shown)"
        )));
    };
    // The names below the root, by the rules of every `files.*` path (names.rs): none made only
    // of dots and spaces, which Windows could read as `..`, and the Windows-only rules there. The
    // folders above the root are the session's own and are not judged.
    for component in &spelled[root_length..] {
        if let Component::Normal(name) = component {
            let name = name
                .to_str()
                .ok_or_else(|| FilesError::BadPath("the path is not valid text".to_owned()))?;
            if let Some(why) = names::name_problem(name) {
                return Err(FilesError::BadPath(format!("{given:?} {why}")));
            }
        }
    }
    // What is opened is exactly what was checked: the path with `.` and `..` worked out as
    // written, so a `.. ` cancelled by a later `..` never reaches the file system, where Windows
    // could read it as `..` and climb above the root.
    let resolved = resolve(&spelled.iter().collect::<PathBuf>())?;
    // The deepest root that holds the path.
    let found = canonicals
        .iter()
        .enumerate()
        .filter_map(|(index, canonical)| {
            let canonical = canonical.as_ref()?;
            let below = resolved.strip_prefix(canonical).ok()?;
            Some((index, canonical.components().count(), below.to_path_buf()))
        })
        .max_by_key(|(_, depth, _)| *depth);
    let Some((index, _, below)) = found else {
        return Err(FilesError::BadPath(format!(
            "{given:?} is not inside any folder of this session (another session's worktree \
             or a place outside its folders is not shown)"
        )));
    };
    let mut parts: Vec<String> = Vec::new();
    for component in below.components() {
        match component {
            Component::Normal(name) => parts.push(
                name.to_str()
                    .ok_or_else(|| FilesError::BadPath("the path is not valid text".to_owned()))?
                    .to_owned(),
            ),
            Component::CurDir => {}
            _ => return Err(FilesError::Outside),
        }
    }
    let path = parts.join("/");
    // The same spelling rules as every other `files.*` path.
    names::components(&path)?;
    let root = u32::try_from(index).map_err(|_| FilesError::NoRoot(u32::MAX))?;
    // Opening the root checks it is still the folder that was recorded.
    let ((), rerecorded) = service.with_root(files, root, |_| Ok(()))?;
    Ok((FilesLocateResult { root, path }, rerecorded))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn under(path: &str, base: &str) -> bool {
        lexical(Path::new(path)).is_some_and(|spelled| lexically_under(&spelled, Path::new(base)))
    }

    #[test]
    fn spelling_alone_decides_what_is_under_a_root() {
        assert!(under("/work/demo/src/a.rs", "/work/demo"));
        assert!(under("/work/demo/src/../b.rs", "/work/demo"));
        assert!(under("/work/demo", "/work/demo"));
        assert!(!under("/work/demo/../other/x.md", "/work/demo"));
        assert!(!under("/work/demolition/x.md", "/work/demo"));
        assert!(!under("/../work/demo/x", "/work/demo"));
        assert!(!under("//evil.example/share/x.md", "/work/demo"));
    }

    #[cfg(windows)]
    #[test]
    fn a_unc_climb_is_not_under_a_unc_root() {
        assert!(under(r"\\srv\share\proj\a.md", r"\\srv\share\proj"));
        assert!(under(r"C:\Work\Demo\a.md", r"c:\work\demo"));
        assert!(!under(r"\\evil\share\x.md", r"\\srv\share\proj"));
        assert!(!under(r"\\srv\share\proj\..\..\x.md", r"\\srv\share\proj"));
        assert!(!under(r"\\srv\other\proj\a.md", r"\\srv\share\proj"));
        assert!(!under(r"\\?\UNC\evil\share\x.md", r"\\srv\share\proj"));
        assert!(!under(r"C:\Windows\win.ini", r"C:\work\demo"));
    }
}

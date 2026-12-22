//! The evaluation request's one explicit workflow pack.

use std::path::Path;

use imperium_workflow::Pack;

pub(super) fn load(dir: &str) -> Result<Pack, String> {
    let path = Path::new(dir);
    let invalid =
        || format!("the workflow pack folder {dir:?} must be an existing local absolute path");
    if !is_local_absolute(path) {
        return Err(invalid());
    }
    let root = path.canonicalize().map_err(|_| invalid())?;
    if !is_local_absolute(&root) || !root.is_dir() {
        return Err(invalid());
    }
    Pack::load_local_checked(&root)
        .map_err(|error| format!("invalid workflow pack {dir:?}: {error}"))
}

fn is_local_absolute(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};

        path.is_absolute()
            && matches!(
                path.components().next(),
                Some(Component::Prefix(prefix))
                    if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            )
    }
    #[cfg(not(windows))]
    {
        path.is_absolute()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workflow_pack_must_be_an_existing_absolute_directory() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("file.md");
        std::fs::write(&file, "A file").unwrap();
        for path in [Path::new("relative"), &root.path().join("missing"), &file] {
            let error = load(path.to_str().unwrap()).unwrap_err();
            assert!(error.contains("existing local absolute path"), "{error}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn network_and_device_paths_are_refused_before_resolving() {
        for dir in [
            r"\\host\share\pack",
            r"\\?\UNC\host\share\pack",
            r"\\.\pipe\pack",
        ] {
            assert!(!is_local_absolute(Path::new(dir)), "{dir}");
        }
    }

    #[test]
    fn an_explicit_local_folder_must_contain_a_workflow_pack() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().to_str().unwrap();
        let error = load(path).unwrap_err();
        assert!(error.contains("invalid workflow pack"), "{error}");

        std::fs::write(root.path().join("AGENTS.md"), "# Evaluation workflow\n").unwrap();
        let pack = load(path).unwrap();
        assert_eq!(pack.entry, "AGENTS.md");
        assert!(!pack.trusted);
    }
}

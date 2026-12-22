//! Metadata for Ratio packages declared by a workflow pack.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use super::{MANIFEST, PackError, Tree};
use crate::text;

#[derive(Default, Deserialize)]
pub(super) struct Ratio {
    #[serde(default)]
    packages: BTreeMap<String, String>,
}

impl Ratio {
    pub(super) fn package_paths(
        self,
        root: &Path,
        tree: &dyn Tree,
    ) -> Result<BTreeMap<String, String>, PackError> {
        self.packages
            .into_iter()
            .map(|(name, path)| {
                validate_path(&name, &path, tree)
                    .map(|path| (name, path))
                    .map_err(|reason| {
                        PackError::Manifest(root.join(MANIFEST).display().to_string(), reason)
                    })
            })
            .collect()
    }
}

fn validate_path(name: &str, path: &str, tree: &dyn Tree) -> Result<String, String> {
    if name.trim().is_empty() {
        return Err("ratio.packages contains an empty package name".into());
    }
    let invalid =
        || format!("ratio.packages entry {name:?} must name a pack-relative .ratio file: {path:?}");
    if path.contains('#') || path.starts_with('\\') || path.starts_with("${CLAUDE_PLUGIN_ROOT}/") {
        return Err(invalid());
    }
    let normalized = text::resolve_link("", "", path).ok_or_else(invalid)?;
    if !normalized.ends_with(".ratio") {
        return Err(invalid());
    }
    if !tree.is_contained_file(&normalized) {
        return Err(format!(
            "ratio.packages entry {name:?} does not name a file inside the pack: {path:?}"
        ));
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::super::Pack;

    const MANIFEST: &str = "imperium-workflow.toml";

    fn pack_fixture(manifest: &str) -> tempfile::TempDir {
        let pack = tempfile::tempdir().unwrap();
        std::fs::write(pack.path().join("AGENTS.md"), "# Pack entry\n").unwrap();
        std::fs::write(pack.path().join(MANIFEST), manifest).unwrap();
        pack
    }

    #[test]
    fn loads_doctrine_package_names_and_normalized_paths() {
        let pack = pack_fixture(
            r#"
iwc = "1.2"
[ratio.packages]
wf_support = "ratio/wf_support/main.ratio"
"implement-node" = "./orchestrations/implement-node/main.ratio"
"#,
        );
        for folder in ["ratio/wf_support", "orchestrations/implement-node"] {
            let folder = pack.path().join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("main.ratio"), "").unwrap();
        }
        let pack = Pack::load(pack.path()).unwrap();
        assert_eq!(
            pack.ratio_packages()["wf_support"],
            "ratio/wf_support/main.ratio"
        );
        assert_eq!(
            pack.ratio_packages()["implement-node"],
            "orchestrations/implement-node/main.ratio"
        );
    }

    #[test]
    fn rejects_invalid_package_entries() {
        let invalid_entries = [
            ("workflow = 123", "workflow"),
            ("workflow = \"../outside.ratio\"", "pack-relative"),
            ("workflow = \"/absolute.ratio\"", "pack-relative"),
            ("workflow = 'C:\\absolute.ratio'", "pack-relative"),
            ("workflow = '\\rooted.ratio'", "pack-relative"),
            ("workflow = 'file.ratio#entry'", "pack-relative"),
            ("workflow = 'AGENTS.md'", "pack-relative"),
            ("workflow = 'missing.ratio'", "inside the pack"),
            ("workflow = 'directory.ratio'", "inside the pack"),
            ("\"\" = 'file.ratio'", "empty package name"),
        ];
        for (entry, expected) in invalid_entries {
            let pack = pack_fixture(&format!("[ratio.packages]\n{entry}\n"));
            std::fs::create_dir(pack.path().join("directory.ratio")).unwrap();
            let error = Pack::load(pack.path()).unwrap_err().to_string();
            assert!(
                error.contains(MANIFEST) && error.contains(expected),
                "{error}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_package_symlinks_to_files_outside_the_pack() {
        let pack = pack_fixture("[ratio.packages]\nworkflow = 'linked.ratio'\n");
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("main.ratio");
        std::fs::write(&target, "").unwrap();
        std::os::unix::fs::symlink(target, pack.path().join("linked.ratio")).unwrap();

        let error = Pack::load(pack.path()).unwrap_err().to_string();
        assert!(error.contains("inside the pack"), "{error}");
    }

    #[test]
    fn legacy_packs_have_no_ratio_packages() {
        let pack = pack_fixture("iwc = \"1.1\"\n[hosts]\nimperium = 'IMPERIUM.md'\n");
        std::fs::write(pack.path().join("IMPERIUM.md"), "# Host\n").unwrap();
        let legacy = Pack::load(pack.path()).unwrap();
        assert_eq!(legacy.host_entry.as_deref(), Some("IMPERIUM.md"));
        assert!(legacy.ratio_packages().is_empty());

        std::fs::remove_file(pack.path().join(MANIFEST)).unwrap();
        let conventional = Pack::load(pack.path()).unwrap();
        assert_eq!(conventional.entry, "AGENTS.md");
        assert!(conventional.ratio_packages().is_empty());
    }
}

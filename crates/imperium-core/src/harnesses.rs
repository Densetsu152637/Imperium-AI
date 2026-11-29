//! The harness registry (docs/plans/ratio-host.md, D7): where a Ratio package named by a run
//! comes from, and the trust it has.
//!
//! | Name | Source | Trust |
//! | --- | --- | --- |
//! | `std:<name>` | the pinned `ratio-lang`'s built-in packages | `std` |
//! | `user:<name>` | `<config>/harnesses/<name>/`, else the package this build ships from `harnesses/` | `user` |
//! | a bare name | `std`, then `user` | as found |
//! | a path ending `.ratio` | the file's own folder, the file its entry | `user` under `<config>/harnesses/`, else `project` |
//!
//! A path is judged on its canonical form, so `<config>/harnesses/../x.ratio` is outside the
//! folder. Links are refused by one rule everywhere: `<config>/harnesses` itself when it is a
//! link, the file and its folder, any folder on the path given that resolves into
//! `<config>/harnesses`, and every component of every file a package reads (the registry's
//! duties of Ratio's `Registry` trait). A package reads only its entry file and what that imports,
//! through the loader, once, and is compiled from what was read. Plugins', projects' and authored
//! packages arrive in later stages and are refused by name until then.

use std::path::{Path, PathBuf};

use imperium_engine::ratio::lang::{
    MemoryRegistry, PackageId, PackageName, Registry, RegistryError, RelPath, Source,
};
use imperium_engine::ratio::{Program, compile};

/// The packages this build ships: `(package, file, source)`, from `harnesses/` at build time.
const SHIPPED: &[(&str, &str, &str)] = include!(concat!(env!("OUT_DIR"), "/shipped_harnesses.rs"));

/// A package ready to run, and where it came from.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub program: Program,
    /// `std`, `user (shipped)`, `user` or `project`.
    pub source: String,
}

/// The names of the packages this build ships.
pub fn shipped() -> Vec<&'static str> {
    let mut names: Vec<&str> = SHIPPED.iter().map(|(p, _, _)| *p).collect();
    names.dedup();
    names
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink() || reparse(&m))
}

#[cfg(windows)]
fn reparse(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn reparse(_metadata: &std::fs::Metadata) -> bool {
    false
}

/// Whether the open file has more than one name (a hard link), from its handle.
#[cfg(unix)]
fn hard_linked(_file: &std::fs::File, metadata: &std::fs::Metadata) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    Ok(metadata.nlink() > 1)
}

/// Whether the open file has more than one name (a hard link), from its handle
/// (`GetFileInformationByHandle`'s `nNumberOfLinks`).
#[cfg(windows)]
fn hard_linked(file: &std::fs::File, _metadata: &std::fs::Metadata) -> std::io::Result<bool> {
    Ok(imperium_ipc::link_count(file)? > 1)
}

#[cfg(not(any(unix, windows)))]
fn hard_linked(_file: &std::fs::File, _metadata: &std::fs::Metadata) -> std::io::Result<bool> {
    Ok(false)
}

fn package_id(source: Source, name: &str) -> Result<PackageId, String> {
    let name =
        PackageName::parse(name).map_err(|e| format!("`{name}` is not a package name: {e}"))?;
    Ok(PackageId::new(source, name))
}

fn link_refused(path: &Path) -> String {
    format!(
        "{} is a link, which a harness is never loaded through",
        path.display()
    )
}

/// `<config>/harnesses`, refused when it is itself a link (for a `user:` package and a path alike).
fn harness_folder(config_dir: &Path) -> Result<PathBuf, String> {
    let folder = config_dir.join("harnesses");
    if is_link(&folder) {
        return Err(link_refused(&folder));
    }
    Ok(folder)
}

/// One package on disk, read lazily through Ratio's loader: only its entry file and the files it
/// imports are opened. Each file is reached one component at a time from the package's root,
/// refusing links, names that only match case-insensitively, then opened once without following
/// a link, and that handle checked (a regular file, not a reparse point, a single name) and read,
/// up to the loader's limit.
struct DiskPackage {
    id: PackageId,
    root: PathBuf,
    entry: RelPath,
}

impl DiskPackage {
    fn open(&self, path: &RelPath, max_bytes: usize) -> Result<Vec<u8>, RegistryError> {
        if is_link(&self.root) {
            return Err(RegistryError::Link);
        }
        let mut at = self.root.clone();
        for component in path.as_str().split('/') {
            // The name on disk must be exactly this one, even on a case-insensitive file system.
            let exact = std::fs::read_dir(&at)
                .map_err(|_| RegistryError::Other)?
                .filter_map(Result::ok)
                .any(|e| e.file_name().to_str() == Some(component));
            if !exact {
                return Err(RegistryError::NotFound);
            }
            at.push(component);
            if is_link(&at) {
                return Err(RegistryError::Link);
            }
        }
        // Opened once, without following a link at its last part, and every check made on that
        // handle, so the file cannot be swapped between the checks and the read.
        let file = crate::plugin_records::open_nofollow(&at).map_err(|_| RegistryError::Link)?;
        let metadata = file.metadata().map_err(|_| RegistryError::Other)?;
        if crate::plugin_records::is_link(&metadata) {
            return Err(RegistryError::Link);
        }
        if !metadata.is_file() {
            return Err(RegistryError::NotFound);
        }
        if hard_linked(&file, &metadata).map_err(|_| RegistryError::Other)? {
            return Err(RegistryError::Link);
        }
        if metadata.len() > max_bytes as u64 {
            return Err(RegistryError::TooLarge);
        }
        let mut bytes = Vec::new();
        let limit = u64::try_from(max_bytes)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        std::io::Read::read_to_end(&mut std::io::Read::take(file, limit), &mut bytes)
            .map_err(|_| RegistryError::Other)?;
        if bytes.len() > max_bytes {
            return Err(RegistryError::TooLarge);
        }
        Ok(bytes)
    }
}

impl Registry for DiskPackage {
    fn find(&self, source: &Source, name: &PackageName) -> Result<Option<RelPath>, RegistryError> {
        Ok((*source == self.id.source && *name == self.id.name).then(|| self.entry.clone()))
    }

    fn read(
        &self,
        package: &PackageId,
        path: &RelPath,
        max_bytes: usize,
    ) -> Result<Vec<u8>, RegistryError> {
        if *package != self.id {
            return Err(RegistryError::NotFound);
        }
        self.open(path, max_bytes)
    }
}

fn shipped_package(name: &str) -> Result<Option<MemoryRegistry>, String> {
    let files: Vec<_> = SHIPPED.iter().filter(|(p, _, _)| *p == name).collect();
    if files.is_empty() {
        return Ok(None);
    }
    let id = package_id(Source::User, name)?;
    let mut registry = MemoryRegistry::new();
    for (_, path, source) in files {
        let rel = RelPath::parse(path).map_err(|e| format!("{path}: {e:?}"))?;
        registry.add_file(&id, rel, source.as_bytes().to_vec());
    }
    registry.set_entry(
        &id,
        RelPath::parse("main.ratio").map_err(|e| format!("{e:?}"))?,
    );
    Ok(Some(registry))
}

fn compiled(registry: &dyn Registry, name: &str, source: &str) -> Result<Resolved, String> {
    let program = compile(registry, name).map_err(|e| e.to_string())?;
    Ok(Resolved {
        program,
        source: source.to_owned(),
    })
}

/// A `user:` package: the user's folder when it has one, else the shipped package.
fn user_package(name: &str, config_dir: &Path) -> Result<Option<Resolved>, String> {
    let qualified = format!("user:{name}");
    let package = config_dir.join("harnesses").join(name);
    if package.exists() || is_link(&package) {
        let folder = harness_folder(config_dir)?;
        let disk = DiskPackage {
            id: package_id(Source::User, name)?,
            root: folder.join(name),
            entry: RelPath::parse("main.ratio").map_err(|e| format!("{e:?}"))?,
        };
        return compiled(&disk, &qualified, "user").map(Some);
    }
    match shipped_package(name)? {
        Some(registry) => compiled(&registry, &qualified, "user (shipped)").map(Some),
        None => Ok(None),
    }
}

fn std_package(name: &str) -> Result<Option<Resolved>, String> {
    if !imperium_engine::ratio::lang::std_packages()
        .iter()
        .any(|p| p.name == name)
    {
        return Ok(None);
    }
    compiled(&MemoryRegistry::new(), &format!("std:{name}"), "std").map(Some)
}

/// Whether `path` lies in `folder`, lexically or once resolved.
fn within(path: &Path, folder: &Path, real_folder: Option<&Path>) -> bool {
    path.starts_with(folder)
        || real_folder.is_some_and(|real| path.canonicalize().is_ok_and(|p| p.starts_with(real)))
}

/// A package loaded by path: `user` trust only for a file whose canonical path is under
/// `<config>/harnesses/`, `project` trust otherwise; links refused.
fn path_package(path: &Path, config_dir: &Path) -> Result<Resolved, String> {
    if !path.is_absolute() {
        return Err(format!(
            "the harness file {} must be given as an absolute path",
            path.display()
        ));
    }
    let folder = config_dir.join("harnesses");
    let real_folder = folder.canonicalize().ok();
    let parent = path.parent().ok_or("a harness file has a folder")?;
    // The file and its folder, and every folder on the path given that lies in (or resolves
    // into) `<config>/harnesses`, the folder itself included.
    if is_link(path) {
        return Err(link_refused(path));
    }
    for ancestor in path.ancestors().skip(1) {
        let inside = ancestor == parent || within(ancestor, &folder, real_folder.as_deref());
        if inside && is_link(ancestor) {
            return Err(link_refused(ancestor));
        }
    }
    let real = path
        .canonicalize()
        .map_err(|e| format!("the harness file {}: {e}", path.display()))?;
    let trusted = real_folder.as_ref().is_some_and(|f| real.starts_with(f));
    if trusted {
        // One rule for a linked `<config>/harnesses`, as for a `user:` package.
        harness_folder(config_dir)?;
    }
    let stem = real
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or("a harness file has a name")?;
    let (source, label) = if trusted {
        (Source::User, "user")
    } else {
        (Source::Project, "project")
    };
    let entry = real
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let disk = DiskPackage {
        id: package_id(source, &stem)?,
        root: real
            .parent()
            .ok_or("a harness file has a folder")?
            .to_path_buf(),
        entry: RelPath::parse(&entry).map_err(|e| format!("{entry}: {e:?}"))?,
    };
    compiled(&disk, &format!("{label}:{stem}"), label)
}

/// Resolves what a run names as its harness: a package or the absolute path of a `.ratio` file.
///
/// # Errors
///
/// An unknown package, a source not available yet, a refused link, or a package that does not
/// compile, with its diagnostics.
pub fn resolve(spec: &str, config_dir: &Path) -> Result<Resolved, String> {
    let spec = spec.trim();
    if spec.ends_with(".ratio") {
        return path_package(Path::new(spec), config_dir);
    }
    match spec.split_once(':') {
        Some(("std", name)) => {
            std_package(name)?.ok_or_else(|| format!("no built-in package `std:{name}`"))
        }
        Some(("user", name)) => user_package(name, config_dir)?
            .ok_or_else(|| format!("no package `user:{name}` in your harnesses or Imperium's")),
        Some((source, _)) => Err(format!(
            "`{spec}`: packages from `{source}` load in a later RatioHost stage; use a `std:` or \
             `user:` package, or a file"
        )),
        None => match std_package(spec)? {
            Some(found) => Ok(found),
            None => user_package(spec, config_dir)?.ok_or_else(|| {
                format!(
                    "no harness `{spec}`: not a built-in package, not in {} and not one Imperium \
                     ships ({})",
                    config_dir.join("harnesses").display(),
                    shipped().join(", ")
                )
            }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shipped_harnesses_are_embedded() {
        let names = shipped();
        for name in ["consul", "emperor", "aedile", "apparitor", "quaestor"] {
            assert!(names.contains(&name), "{names:?}");
        }
    }

    #[test]
    fn consul_resolves_by_bare_and_qualified_name_to_the_same_hash() {
        let home = tempfile::tempdir().unwrap();
        let bare = resolve("consul", home.path()).expect("consul");
        let qualified = resolve("user:consul", home.path()).expect("user:consul");
        assert_eq!(bare.program.hash, qualified.program.hash);
        assert_eq!(bare.program.name, "user:consul");
        assert_eq!(bare.source, "user (shipped)");
    }

    #[test]
    fn other_sources_are_refused_until_their_stage() {
        let home = tempfile::tempdir().unwrap();
        for spec in ["plugin:p/x", "project:x", "authored:session/x"] {
            assert!(resolve(spec, home.path()).is_err(), "{spec}");
        }
        assert!(resolve("no_such_harness", home.path()).is_err());
    }
}

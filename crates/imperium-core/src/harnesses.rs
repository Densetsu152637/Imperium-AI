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
//! folder; a symbolic link at the file, at its folder or anywhere under `<config>/harnesses/` on
//! the way to it is refused, as is any link among the files a package is read from. Packages are
//! read once, into memory, and compiled from there: what runs is what was read. Plugins',
//! projects' and authored packages arrive in later stages and are refused by name until then.

use std::path::{Path, PathBuf};

use imperium_engine::ratio::lang::{MemoryRegistry, PackageId, PackageName, RelPath, Source};
use imperium_engine::ratio::{Program, compile};

/// The packages this build ships: `(package, file, source)`, from `harnesses/` at build time.
const SHIPPED: &[(&str, &str, &str)] = include!(concat!(env!("OUT_DIR"), "/shipped_harnesses.rs"));

/// The largest `.ratio` file read from disk.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// The deepest folder a package is read from.
const MAX_DEPTH: usize = 8;
/// The most files one package is read from.
const MAX_FILES: usize = 512;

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

fn package_id(source: Source, name: &str) -> Result<PackageId, String> {
    let name =
        PackageName::parse(name).map_err(|e| format!("`{name}` is not a package name: {e}"))?;
    Ok(PackageId::new(source, name))
}

/// Reads every `.ratio` file under `dir` into `registry` as files of `package`, refusing links.
fn read_folder(
    registry: &mut MemoryRegistry,
    package: &PackageId,
    dir: &Path,
    prefix: &str,
    depth: usize,
    count: &mut usize,
) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!("{} is nested too deep", dir.display()));
    }
    if is_link(dir) {
        return Err(format!(
            "{} is a link, which a package is never read through",
            dir.display()
        ));
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("could not read {}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if is_link(&path) {
            return Err(format!(
                "{} is a link, which a package is never read through",
                path.display()
            ));
        }
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if path.is_dir() {
            read_folder(registry, package, &path, &rel, depth + 1, count)?;
        } else if path.extension().is_some_and(|x| x == "ratio") {
            *count += 1;
            if *count > MAX_FILES {
                return Err(format!("{} has more than {MAX_FILES} files", dir.display()));
            }
            let size = std::fs::metadata(&path)
                .map(|m| m.len())
                .unwrap_or(u64::MAX);
            if size > MAX_FILE_BYTES {
                return Err(format!(
                    "{} is larger than {MAX_FILE_BYTES} bytes",
                    path.display()
                ));
            }
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("could not read {}: {e}", path.display()))?;
            let rel = RelPath::parse(&rel).map_err(|e| format!("{}: {e:?}", path.display()))?;
            registry.add_file(package, rel, bytes);
        }
    }
    Ok(())
}

fn folder_package(source: Source, name: &str, dir: &Path) -> Result<MemoryRegistry, String> {
    let id = package_id(source, name)?;
    let mut registry = MemoryRegistry::new();
    let mut count = 0;
    read_folder(&mut registry, &id, dir, "", 0, &mut count)?;
    registry.set_entry(
        &id,
        RelPath::parse("main.ratio").map_err(|e| format!("{e:?}"))?,
    );
    Ok(registry)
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

fn compiled(registry: &MemoryRegistry, name: &str, source: &str) -> Result<Resolved, String> {
    let program = compile(registry, name).map_err(|e| e.to_string())?;
    Ok(Resolved {
        program,
        source: source.to_owned(),
    })
}

/// A `user:` package: the user's folder when it has one, else the shipped package.
fn user_package(name: &str, config_dir: &Path) -> Result<Option<Resolved>, String> {
    let qualified = format!("user:{name}");
    let folder = config_dir.join("harnesses").join(name);
    if folder.join("main.ratio").exists() || is_link(&folder) {
        let registry = folder_package(Source::User, name, &folder)?;
        return compiled(&registry, &qualified, "user").map(Some);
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
    // A link at the file or its folder, or anywhere under the user's harness folder on the way
    // to it, is refused before anything is read.
    let parent = path.parent().ok_or("a harness file has a folder")?;
    let mut lexically_under = Vec::new();
    for ancestor in path.ancestors() {
        if ancestor == folder.as_path() {
            lexically_under.push(ancestor);
            break;
        }
        lexically_under.push(ancestor);
    }
    let under_folder = path.starts_with(&folder);
    let checked: Vec<&Path> = if under_folder {
        lexically_under
    } else {
        vec![path, parent]
    };
    if let Some(link) = checked.iter().find(|p| is_link(p)) {
        return Err(format!(
            "{} is a link, which a harness is never loaded through",
            link.display()
        ));
    }
    let real = path
        .canonicalize()
        .map_err(|e| format!("the harness file {}: {e}", path.display()))?;
    let trusted = folder
        .canonicalize()
        .is_ok_and(|real_folder| real.starts_with(real_folder));
    let stem = real
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or("a harness file has a name")?;
    let (source, label) = if trusted {
        (Source::User, "user")
    } else {
        (Source::Project, "project")
    };
    let id = package_id(source.clone(), &stem)?;
    let mut registry = MemoryRegistry::new();
    let mut count = 0;
    let real_parent = real.parent().ok_or("a harness file has a folder")?;
    read_folder(&mut registry, &id, real_parent, "", 0, &mut count)?;
    let entry = real
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    registry.set_entry(
        &id,
        RelPath::parse(&entry).map_err(|e| format!("{entry}: {e:?}"))?,
    );
    compiled(&registry, &format!("{label}:{stem}"), label)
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

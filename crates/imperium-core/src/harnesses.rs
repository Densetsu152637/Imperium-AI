//! The harness registry: where a Ratio package named by a run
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
//!
//! One registry serves every `user:` package at once ([`UserRegistry`]), so a package loaded by
//! path or from `<config>/harnesses/` can import another `user:` package (the user's own folder
//! first, then the shipped one).
//!
//! **Selection** ([`select`], RatioHost D8): what `--harness`, `--profile`, `session.create`'s
//! `harness`, `set_harness` and `harness.select` name is a harness profile, a package or a
//! file. A bare name is a profile when one has that name (the user's `<config>/agents/`, then the
//! built-in profiles named after the shipped packages), else a package (`std`, then `user`); a
//! qualified name is a package; a path ending `.ratio` is a package of its own root.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use imperium_extensions::AgentDef;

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
    /// The folder or file it was read from; `None` for a built-in or shipped package.
    pub path: Option<PathBuf>,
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

/// Whether the folder open as `dir` holds an entry named exactly `name` (even on a
/// case-insensitive file system), read from the handle.
#[cfg(unix)]
fn holds_exactly(dir: &rustix::fd::OwnedFd, name: &str) -> Result<bool, RegistryError> {
    let mut entries = rustix::fs::Dir::read_from(dir).map_err(|_| RegistryError::Other)?;
    while let Some(entry) = entries.read() {
        let entry = entry.map_err(|_| RegistryError::Other)?;
        if entry.file_name().to_bytes() == name.as_bytes() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `components` under `root`, walked by handle: `root` opened without following a link, then
/// each folder with `openat(O_NOFOLLOW | O_DIRECTORY)` on the one before and the file with
/// `openat(O_NOFOLLOW)`, so a link anywhere on the way is refused and nothing is looked up by
/// path again.
#[cfg(unix)]
fn open_beneath(root: &Path, components: &[&str]) -> Result<std::fs::File, RegistryError> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    let refused = |error: Errno| match error {
        Errno::NOENT => RegistryError::NotFound,
        Errno::LOOP | Errno::NOTDIR | Errno::MLINK => RegistryError::Link,
        _ => RegistryError::Other,
    };
    let folder = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let mut dir = rustix::fs::open(root, folder, Mode::empty()).map_err(refused)?;
    let Some((last, folders)) = components.split_last() else {
        return Err(RegistryError::NotFound);
    };
    for component in folders {
        if !holds_exactly(&dir, component)? {
            return Err(RegistryError::NotFound);
        }
        dir = rustix::fs::openat(&dir, *component, folder, Mode::empty()).map_err(refused)?;
    }
    if !holds_exactly(&dir, last)? {
        return Err(RegistryError::NotFound);
    }
    let file = rustix::fs::openat(
        &dir,
        *last,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(refused)?;
    Ok(std::fs::File::from(file))
}

/// The Windows equivalent of the walk by handle: each folder from `root` down is opened as
/// itself (`FILE_FLAG_OPEN_REPARSE_POINT`, so a reparse point is opened, seen and refused rather
/// than followed) and held open without `FILE_SHARE_DELETE` until the file is open, so none of
/// them can be renamed, removed or replaced by a link meanwhile; the file is opened the same way.
#[cfg(windows)]
fn open_beneath(root: &Path, components: &[&str]) -> Result<std::fs::File, RegistryError> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_SHARE_READ: u32 = 0x1;
    const FILE_SHARE_WRITE: u32 = 0x2;
    let open = |at: &Path, folder: bool| -> Result<std::fs::File, RegistryError> {
        let mut options = std::fs::OpenOptions::new();
        options
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
        if folder {
            // Held without `FILE_SHARE_DELETE`: the folder cannot be renamed or removed.
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        }
        let handle = options.open(at).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => RegistryError::NotFound,
            _ => RegistryError::Other,
        })?;
        let metadata = handle.metadata().map_err(|_| RegistryError::Other)?;
        if crate::plugin_records::is_link(&metadata) || reparse(&metadata) {
            return Err(RegistryError::Link);
        }
        if folder && !metadata.is_dir() {
            return Err(RegistryError::NotFound);
        }
        Ok(handle)
    };
    let mut held = vec![open(root, true)?];
    let mut at = root.to_path_buf();
    for (index, component) in components.iter().enumerate() {
        // The name on disk must be exactly this one: the folder is held, so its listing is of
        // the folder the walk is in.
        let exact = std::fs::read_dir(&at)
            .map_err(|_| RegistryError::Other)?
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_str() == Some(*component));
        if !exact {
            return Err(RegistryError::NotFound);
        }
        at.push(component);
        if index + 1 == components.len() {
            let file = open(&at, false)?;
            drop(held);
            return Ok(file);
        }
        held.push(open(&at, true)?);
    }
    Err(RegistryError::NotFound)
}

#[cfg(not(any(unix, windows)))]
fn open_beneath(root: &Path, components: &[&str]) -> Result<std::fs::File, RegistryError> {
    let mut at = root.to_path_buf();
    for component in components {
        at.push(component);
        if is_link(&at) {
            return Err(RegistryError::Link);
        }
    }
    crate::plugin_records::open_nofollow(&at).map_err(|_| RegistryError::Link)
}

/// One package on disk, read lazily through Ratio's loader: only its entry file and the files it
/// imports are opened. Each file is reached by handle from the package's root
/// ([`open_beneath`]), refusing links and names that only match case-insensitively, and the
/// file's own handle checked (a regular file, not a reparse point, a single name) and read, up
/// to the loader's limit.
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
        let components: Vec<&str> = path.as_str().split('/').collect();
        // Reached by handle from the package's root, one component at a time, so no folder on
        // the way can be swapped for a link between a check and the open; every check on the
        // file is then made on its own handle, so it cannot be swapped before the read.
        let file = open_beneath(&self.root, &components)?;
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

/// Every package this build ships, as `user:` packages.
fn shipped_registry() -> Result<MemoryRegistry, String> {
    let mut registry = MemoryRegistry::new();
    for name in shipped() {
        let id = package_id(Source::User, name)?;
        for (_, path, source) in SHIPPED.iter().filter(|(p, _, _)| *p == name) {
            let rel = RelPath::parse(path).map_err(|e| format!("{path}: {e:?}"))?;
            registry.add_file(&id, rel, source.as_bytes().to_vec());
        }
        registry.set_entry(
            &id,
            RelPath::parse("main.ratio").map_err(|e| format!("{e:?}"))?,
        );
    }
    Ok(registry)
}

/// The registry a package is compiled from: the package itself when it is a file of its own
/// root, and every `user:` package, from `<config>/harnesses/<name>/` when the user has that
/// folder, else the one this build ships. A user's folder replaces the shipped package of its
/// name whole: their files are never mixed.
struct UserRegistry {
    folder: PathBuf,
    primary: Option<DiskPackage>,
    shipped: MemoryRegistry,
}

impl UserRegistry {
    fn new(config_dir: &Path, primary: Option<DiskPackage>) -> Result<UserRegistry, String> {
        Ok(UserRegistry {
            folder: config_dir.join("harnesses"),
            primary,
            shipped: shipped_registry()?,
        })
    }

    /// The user's own folder of package `name`, when there is one (or a link where it would be,
    /// which [`DiskPackage::open`] then refuses).
    fn user_folder(&self, name: &PackageName) -> Option<DiskPackage> {
        let root = self.folder.join(name.as_str());
        (root.exists() || is_link(&root) || is_link(&self.folder)).then(|| DiskPackage {
            id: PackageId::new(Source::User, name.clone()),
            root,
            entry: RelPath::parse("main.ratio").expect("a relative path"),
        })
    }
}

impl Registry for UserRegistry {
    fn find(&self, source: &Source, name: &PackageName) -> Result<Option<RelPath>, RegistryError> {
        if let Some(primary) = &self.primary
            && primary.id.source == *source
            && primary.id.name == *name
        {
            return Ok(Some(primary.entry.clone()));
        }
        if *source != Source::User {
            return Ok(None);
        }
        match self.user_folder(name) {
            Some(disk) => Ok(Some(disk.entry)),
            None => self.shipped.find(source, name),
        }
    }

    fn read(
        &self,
        package: &PackageId,
        path: &RelPath,
        max_bytes: usize,
    ) -> Result<Vec<u8>, RegistryError> {
        if let Some(primary) = &self.primary
            && primary.id == *package
        {
            return primary.open(path, max_bytes);
        }
        if package.source != Source::User {
            return Err(RegistryError::NotFound);
        }
        if is_link(&self.folder) {
            return Err(RegistryError::Link);
        }
        match self.user_folder(&package.name) {
            Some(disk) => disk.open(path, max_bytes),
            None => self.shipped.read(package, path, max_bytes),
        }
    }
}

fn compiled(
    registry: &dyn Registry,
    name: &str,
    source: &str,
    path: Option<PathBuf>,
) -> Result<Resolved, String> {
    let program = compile(registry, name).map_err(|e| e.to_string())?;
    Ok(Resolved {
        program,
        source: source.to_owned(),
        path,
    })
}

/// A `user:` package: the user's folder when it has one, else the shipped package.
fn user_package(name: &str, config_dir: &Path) -> Result<Option<Resolved>, String> {
    let qualified = format!("user:{name}");
    let package = config_dir.join("harnesses").join(name);
    let registry = UserRegistry::new(config_dir, None)?;
    if package.exists() || is_link(&package) {
        harness_folder(config_dir)?;
        return compiled(&registry, &qualified, "user", Some(package)).map(Some);
    }
    if !shipped().contains(&name) {
        return Ok(None);
    }
    compiled(&registry, &qualified, "user (shipped)", None).map(Some)
}

fn std_package(name: &str) -> Result<Option<Resolved>, String> {
    if !imperium_engine::ratio::lang::std_packages()
        .iter()
        .any(|p| p.name == name)
    {
        return Ok(None);
    }
    compiled(&MemoryRegistry::new(), &format!("std:{name}"), "std", None).map(Some)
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
    let registry = UserRegistry::new(config_dir, Some(disk))?;
    compiled(&registry, &format!("{label}:{stem}"), label, Some(real))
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

/// `ratio.limits` as the interpreter's limits, clamped to Ratio's maxima.
pub fn limits(settings: &imperium_config::RatioLimits) -> imperium_engine::ratio::lang::Limits {
    imperium_engine::ratio::lang::Limits {
        steps: settings.steps,
        heap: settings.heap_mb.saturating_mul(1024 * 1024),
        call_depth: u32::try_from(settings.call_depth).unwrap_or(u32::MAX),
    }
    .clamped()
}

/// What a selection names: the native loop, or a package with what its profile adds.
#[derive(Debug, Clone)]
pub enum Choice {
    Native {
        /// The profile that chose it, when one did.
        profile: Option<String>,
        /// That profile's file, whose `model`, `tools` and body apply to the session's root
        /// (RatioHost D8: they keep their meaning).
        agent: Option<Box<AgentDef>>,
    },
    Ratio(Box<Selection>),
}

impl Choice {
    /// The profile's file when one was selected: what the session's root takes its model,
    /// tools and instructions from.
    pub fn agent(&self) -> Option<&AgentDef> {
        match self {
            Choice::Native { agent, .. } => agent.as_deref(),
            Choice::Ratio(selection) => selection.agent.as_ref(),
        }
    }
}

/// A selected package, pinned: the compiled program is what runs until the user selects again.
#[derive(Debug, Clone)]
pub struct Selection {
    pub resolved: Resolved,
    /// The harness profile the name was, when it was one.
    pub profile: Option<String>,
    /// Where that profile came from (`user`, `builtin`, `plugin:<name>`, `project`).
    pub profile_origin: Option<String>,
    /// The profile's file (its `model`, `tools` and body apply to the root).
    pub agent: Option<AgentDef>,
    /// `[harness.settings]` for this agent: the user's own, with the profile's
    /// `harness_settings` merged in for the package when the profile is the user's or built in.
    pub settings: BTreeMap<String, BTreeMap<String, String>>,
    /// What to tell the user (a plugin or project profile's settings that were ignored).
    pub notices: Vec<String>,
}

/// The profiles a bare name can be: the user's own (`<config>/agents/`), any others the caller
/// found (plugins', a trusted project's), then the built-in ones named after the shipped
/// packages; the first of a name wins.
///
/// The names of the built-in profiles are reserved for harness profiles: an agent file of such
/// a name with no `harness` of its own (a plain subagent) is left out, with a notice, so it
/// cannot turn `--harness consul` into a native run. It stays a subagent for `spawn_agent`; a
/// file that does name a `harness` replaces the built-in profile as the plan says.
pub fn profiles(config_dir: &Path, others: &[AgentDef]) -> (Vec<AgentDef>, Vec<String>) {
    let (user, mut notices) =
        imperium_extensions::agents::discover(&[imperium_extensions::AgentFolder::new(
            config_dir.join("agents"),
            "user",
        )]);
    let reserved = shipped();
    let mut all: Vec<AgentDef> = Vec::new();
    let builtin = imperium_extensions::builtin_profiles(&reserved);
    for agent in user
        .into_iter()
        .chain(others.iter().cloned())
        .chain(builtin)
    {
        if agent.harness.is_none() && reserved.contains(&agent.name.as_str()) {
            notices.push(format!(
                "the agent {} ({}) was not used as a harness profile: `{}` names a built-in \
                 harness profile, and a plain agent file cannot replace it; rename the file or \
                 give it a `harness`",
                agent.name, agent.origin, agent.name
            ));
            continue;
        }
        if !all.iter().any(|a| a.name == agent.name) {
            all.push(agent);
        }
    }
    (all, notices)
}

/// What a profile carries that applies only when a session starts (its `model`, its `tools`
/// and its body), named for the refusal of a mid-session selection; `None` when it has none.
pub fn start_only(agent: &AgentDef) -> Option<&'static str> {
    let model = agent.model.as_deref().is_some_and(|m| m != "inherit");
    let tools = agent.tools.is_some() || agent.no_tools;
    let body = !agent.prompt.trim().is_empty();
    match (model, tools, body) {
        (false, false, false) => None,
        (_, true, _) => Some("`tools`"),
        (_, _, true) => Some("instructions"),
        (true, false, false) => Some("a `model`"),
    }
}

/// Whether a profile's `harness_settings` may reach `meta.setting`: only the user's own
/// configuration and the built-in source, never a plugin's or a project's file.
pub(crate) fn settings_trusted(origin: &str) -> bool {
    origin == "user" || origin == imperium_extensions::BUILTIN_ORIGIN
}

/// Resolves a selection (`--harness`, `--profile`, `session.create`'s `harness`, `set_harness`,
/// `harness.select`): `native`, a profile, a package or a `.ratio` file. `settings` is
/// `[harness.settings]` of the user's own configuration.
///
/// # Errors
///
/// As [`resolve`], and a profile whose `harness` does not resolve.
pub fn select(
    spec: &str,
    profiles: &[AgentDef],
    settings: &BTreeMap<String, BTreeMap<String, String>>,
    config_dir: &Path,
) -> Result<Choice, String> {
    let spec = spec.trim();
    if spec.is_empty() || spec == "native" {
        return Ok(Choice::Native {
            profile: None,
            agent: None,
        });
    }
    let bare = !spec.contains(':') && !spec.ends_with(".ratio");
    let profile = bare
        .then(|| profiles.iter().find(|p| p.name == spec))
        .flatten();
    let Some(profile) = profile else {
        return Ok(Choice::Ratio(Box::new(Selection {
            resolved: runnable(resolve(spec, config_dir)?)?,
            profile: None,
            profile_origin: None,
            agent: None,
            settings: settings.clone(),
            notices: Vec::new(),
        })));
    };
    let package = match profile.harness.as_deref() {
        None | Some("native") => {
            return Ok(Choice::Native {
                profile: Some(profile.name.clone()),
                agent: Some(Box::new(profile.clone())),
            });
        }
        Some(harness) => harness.strip_prefix("ratio:").unwrap_or(harness),
    };
    let resolved = resolve(package, config_dir)
        .and_then(runnable)
        .map_err(|e| format!("the profile {} names {package}: {e}", profile.name))?;
    let mut merged = settings.clone();
    let mut notices = Vec::new();
    if !profile.harness_settings.is_empty() {
        if settings_trusted(&profile.origin) {
            merged
                .entry(resolved.program.name.clone())
                .or_default()
                .extend(profile.harness_settings.clone());
        } else {
            notices.push(format!(
                "the {} profile {}'s harness_settings were ignored: only your own profiles \
                 and the built-in ones configure a harness",
                profile.origin, profile.name
            ));
        }
    }
    Ok(Choice::Ratio(Box::new(Selection {
        resolved,
        profile: Some(profile.name.clone()),
        profile_origin: Some(profile.origin.clone()),
        agent: Some(profile.clone()),
        settings: merged,
        notices,
    })))
}

/// `resolved`, when its `@turn` entry can run as a session's or a run's loop.
fn runnable(resolved: Resolved) -> Result<Resolved, String> {
    match &resolved.program.turn_problem {
        Some(problem) => Err(problem.clone()),
        None => Ok(resolved),
    }
}

/// Whether qualified package `name` matches one of `patterns` (`harness.offered`): a pattern
/// is a qualified name, or a prefix ending in `*` (`std:*`, `plugin:p/*`).
pub fn offered(name: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pattern| {
        let pattern = pattern.trim();
        match pattern.strip_suffix('*') {
            Some(prefix) => prefix.contains(':') && name.starts_with(prefix),
            None => pattern == name,
        }
    })
}

/// A package a model names (`spawn_agent`'s `harness`, `run_harness`): only a qualified or
/// bare package name, never a profile or a file, and only one `harness.offered` matches once
/// resolved.
///
/// # Errors
///
/// A path, a name outside `harness.offered`, or what [`resolve`] refuses.
pub fn resolve_offered(
    name: &str,
    patterns: &[String],
    config_dir: &Path,
) -> Result<Resolved, String> {
    let name = name.trim();
    if name.ends_with(".ratio") || name.contains(['/', '\\']) && !name.starts_with("plugin:") {
        return Err(format!(
            "`{name}`: a model can name only an offered package"
        ));
    }
    // A bare name is checked as each name it could resolve to, before anything is compiled.
    let candidates: Vec<String> = if name.contains(':') {
        vec![name.to_owned()]
    } else {
        vec![format!("std:{name}"), format!("user:{name}")]
    };
    if !candidates.iter().any(|c| offered(c, patterns)) {
        return Err(format!("`{name}` is not in harness.offered"));
    }
    let resolved = resolve(name, config_dir)?;
    if !offered(&resolved.program.name, patterns) {
        return Err(format!(
            "`{name}` is {}, which is not in harness.offered",
            resolved.program.name
        ));
    }
    Ok(resolved)
}

/// One package as `harnesses.list` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub version: Option<String>,
    /// `std`, `user`, `user (shipped)`.
    pub source: String,
    pub path: Option<PathBuf>,
    pub hash: Option<String>,
    pub closure_hash: Option<String>,
    pub has_turn: bool,
    /// Why it does not compile.
    pub diagnostics: Option<String>,
    pub offered: bool,
    /// Whether it is the one a name resolves to: a shipped package the user's folder of the
    /// same name replaces is listed with `active: false`.
    pub active: bool,
}

fn listed(
    name: String,
    source: &str,
    path: Option<PathBuf>,
    result: Result<Resolved, String>,
    offered_by: &[String],
    active: bool,
) -> Listed {
    let offered = offered(&name, offered_by);
    match result {
        Ok(resolved) => Listed {
            version: resolved.program.version.clone(),
            hash: Some(resolved.program.hash.clone()),
            closure_hash: Some(resolved.program.closure_hash.clone()),
            has_turn: resolved.program.turn_entry().is_some(),
            diagnostics: resolved.program.turn_problem.clone(),
            name,
            source: source.to_owned(),
            path,
            offered,
            active,
        },
        Err(error) => Listed {
            name,
            version: None,
            source: source.to_owned(),
            path,
            hash: None,
            closure_hash: None,
            has_turn: false,
            diagnostics: Some(error),
            offered,
            active,
        },
    }
}

/// Every package a name can reach: the built-in `std:` packages, the user's folders under
/// `<config>/harnesses/` and the packages this build ships, each compiled now.
pub fn list(config_dir: &Path, offered_by: &[String]) -> Vec<Listed> {
    let mut out = Vec::new();
    for package in imperium_engine::ratio::lang::std_packages() {
        let name = format!("std:{}", package.name);
        let result =
            std_package(package.name).and_then(|found| found.ok_or_else(|| "not found".to_owned()));
        out.push(listed(name, "std", None, result, offered_by, true));
    }
    let folder = config_dir.join("harnesses");
    let mut user_names: Vec<String> = Vec::new();
    if !is_link(&folder)
        && let Ok(entries) = std::fs::read_dir(&folder)
    {
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if entry.file_type().is_ok_and(|t| t.is_dir()) && PackageName::parse(&name).is_ok() {
                user_names.push(name);
            }
        }
    }
    user_names.sort();
    for name in &user_names {
        let result = user_package(name, config_dir)
            .and_then(|found| found.ok_or_else(|| "not found".to_owned()));
        let path = Some(folder.join(name));
        out.push(listed(
            format!("user:{name}"),
            "user",
            path,
            result,
            offered_by,
            true,
        ));
    }
    let shipped_registry = shipped_registry();
    for name in shipped() {
        let qualified = format!("user:{name}");
        let result = shipped_registry
            .clone()
            .and_then(|registry| compiled(&registry, &qualified, "user (shipped)", None));
        let active = !user_names.iter().any(|u| u == name);
        out.push(listed(
            qualified,
            "user (shipped)",
            None,
            result,
            offered_by,
            active,
        ));
    }
    out
}

/// One source file of a package (`harnesses.source`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub path: String,
    pub text: String,
}

/// Longest file `harnesses.source` returns.
const MAX_SOURCE_BYTES: usize = 1024 * 1024;

/// The source files of the package `spec` resolves to (a selection of its own, `std:`, `user:`
/// or a file): what was compiled for its hash, read through the same registry rules. Read-only.
///
/// # Errors
///
/// As [`resolve`].
pub fn source(spec: &str, config_dir: &Path) -> Result<(Resolved, Vec<SourceFile>), String> {
    let resolved = resolve(spec, config_dir)?;
    let name = resolved.program.name.clone();
    let mut files = Vec::new();
    match name.split_once(':') {
        Some(("std", bare)) => {
            if let Some(package) = imperium_engine::ratio::lang::std_packages()
                .iter()
                .find(|p| p.name == bare)
            {
                for file in package.files {
                    files.push(SourceFile {
                        path: file.path.to_owned(),
                        text: file.source.to_owned(),
                    });
                }
            }
        }
        Some((_, bare)) => match &resolved.path {
            None => {
                for (_, path, text) in SHIPPED.iter().filter(|(p, _, _)| *p == bare) {
                    files.push(SourceFile {
                        path: (*path).to_owned(),
                        text: (*text).to_owned(),
                    });
                }
            }
            Some(path) => {
                let (root, source) = if path.is_dir() {
                    (path.clone(), Source::User)
                } else {
                    let label = resolved.source.as_str();
                    (
                        path.parent().map(Path::to_path_buf).unwrap_or_default(),
                        if label == "user" {
                            Source::User
                        } else {
                            Source::Project
                        },
                    )
                };
                let disk = DiskPackage {
                    id: package_id(source, bare)?,
                    root: root.clone(),
                    entry: RelPath::parse("main.ratio").map_err(|e| format!("{e:?}"))?,
                };
                let mut paths = Vec::new();
                ratio_files(&root, "", 0, &mut paths);
                paths.sort();
                for rel in paths {
                    let Ok(parsed) = RelPath::parse(&rel) else {
                        continue;
                    };
                    if let Ok(bytes) = disk.open(&parsed, MAX_SOURCE_BYTES) {
                        files.push(SourceFile {
                            path: rel,
                            text: String::from_utf8_lossy(&bytes).into_owned(),
                        });
                    }
                }
            }
        },
        None => {}
    }
    Ok((resolved, files))
}

/// The `.ratio` files under `dir`, relative to the package root, not through links.
fn ratio_files(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<String>) {
    if depth > 4 || is_link(dir) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        if is_link(&path) {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => ratio_files(&path, &rel, depth + 1, out),
            Ok(kind) if kind.is_file() && name.ends_with(".ratio") => out.push(rel),
            _ => {}
        }
    }
}

/// Runs the `test` blocks of the package `spec` names (a package or a `.ratio` file) against
/// Ratio's testing host: scripted, so no model, tool or file outside the package's fixtures is
/// touched. A shipped package's fixtures are not embedded in this build, so its tests run
/// without them.
///
/// # Errors
///
/// When the package does not resolve, load or check, or the runner cannot start.
pub fn test(
    spec: &str,
    config_dir: &Path,
) -> Result<imperium_engine::ratio::lang::test::TestReport, String> {
    use imperium_engine::ratio::lang::test::{TestFiles, TestOptions};
    let resolved = resolve(spec, config_dir)?;
    let name = resolved.program.name.clone();
    if let Some(bare) = name.strip_prefix("std:") {
        return imperium_engine::ratio::lang::test::run_std(bare, &TestOptions::default())
            .map_err(|e| format!("{name}: {e:?}"));
    }
    let (primary, files) = match &resolved.path {
        Some(path) if path.is_dir() => (
            None,
            TestFiles::Disk {
                base: path.clone(),
                fixtures: "fixtures".into(),
                golden: "golden".into(),
            },
        ),
        Some(file) => {
            let stem = file
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let (source, _) = name.split_once(':').unwrap_or(("project", ""));
            let source = if source == "user" {
                Source::User
            } else {
                Source::Project
            };
            let root = file.parent().map(Path::to_path_buf).unwrap_or_default();
            let entry = file
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            (
                Some(DiskPackage {
                    id: package_id(source, &stem)?,
                    root: root.clone(),
                    entry: RelPath::parse(&entry).map_err(|e| format!("{entry}: {e:?}"))?,
                }),
                TestFiles::Disk {
                    base: root,
                    fixtures: format!("{stem}.fixtures"),
                    golden: format!("{stem}.golden"),
                },
            )
        }
        None => (None, TestFiles::None),
    };
    let registry = UserRegistry::new(config_dir, primary)?;
    let qualified = imperium_engine::ratio::lang::QualifiedName::parse(&name)
        .map_err(|e| format!("{name}: {e:?}"))?;
    let builtin = imperium_engine::ratio::lang::StdRegistry::embedded();
    let loaded = imperium_engine::ratio::lang::Loader::new(&registry, &builtin).load(&qualified);
    let options = TestOptions {
        files,
        ..TestOptions::default()
    };
    imperium_engine::ratio::lang::test::run(&loaded, &options).map_err(|e| format!("{name}: {e:?}"))
}

/// What every subagent harness of a session shares: the names its packages use for models,
/// whether the session is a headless run, its caps, its model's card and `ratio.limits`.
#[derive(Debug, Clone)]
pub struct HarnessBase {
    pub aliases: BTreeMap<String, Option<String>>,
    pub headless: bool,
    pub cost_cap: Option<u64>,
    pub token_cap: Option<u64>,
    pub card: imperium_engine::ratio::lang::frame::Card,
    pub limits: imperium_engine::ratio::lang::Limits,
}

impl HarnessBase {
    /// An interactive session's: the packages' model names are the session's model, no caps
    /// beyond the session's budgets, and the card the session's harness has.
    pub fn interactive(settings: &imperium_config::Settings) -> HarnessBase {
        let mut aliases = BTreeMap::new();
        aliases.insert("princeps".to_owned(), None);
        aliases.insert(imperium_engine::ratio::ROOT_MODEL.to_owned(), None);
        HarnessBase {
            aliases,
            headless: false,
            cost_cap: None,
            token_cap: None,
            card: imperium_engine::ratio::lang::frame::Card {
                max_output: None,
                window: None,
                prices: None,
                local: false,
                structured: imperium_engine::ratio::lang::frame::Structured::None,
                logprobs: false,
            },
            limits: limits(&settings.ratio.limits),
        }
    }
}

/// The harnesses a session's subagents may run (RatioHost stage 6), from the daemon's registry.
///
/// - Nothing runs unless `ratio.enabled` is on (the user's own, narrowed by the environment's).
/// - A model (`spawn_agent`'s `harness`) names only a package `harness.offered` lists, never a
///   file or a path ([`resolve_offered`]), with the user's own `[harness.settings]`.
/// - An agent file names any package when it is the user's own or built in, with its
///   `harness_settings` merged; a project's, a plugin's or a pack's file names only an offered
///   package, and its `harness_settings` are ignored with a notice. Plugins' and projects'
///   packages are refused by [`resolve`] until their stage (the plugin approval and
///   `ratio.trusted_projects`), whoever names them.
/// - The package needs a `@task` entry (the brief as its `TaskInput`) or a `@turn` entry (the
///   brief as the message).
///
/// Each subagent gets fresh keys and a store kept in memory: its state is not resumed after a
/// restart.
#[derive(Debug, Clone)]
pub struct SubagentRegistry {
    pub config_dir: PathBuf,
    pub enabled: bool,
    pub offered: Vec<String>,
    /// `[harness.settings]` of the user's own configuration.
    pub settings: BTreeMap<String, BTreeMap<String, String>>,
    pub base: HarnessBase,
}

impl imperium_engine::ratio::SubagentHarnesses for SubagentRegistry {
    fn resolve(
        &self,
        name: &str,
        by: imperium_engine::ratio::HarnessNamer<'_>,
    ) -> Result<imperium_engine::ratio::SubagentHarness, String> {
        use imperium_engine::ratio::HarnessNamer;
        if !self.enabled {
            return Err(
                "`ratio.enabled` is off: set `[ratio] enabled = true` in your own config.toml to \
                 run a Ratio harness"
                    .to_owned(),
            );
        }
        let mut settings = self.settings.clone();
        let mut notices = Vec::new();
        let resolved = match by {
            HarnessNamer::Model => resolve_offered(name, &self.offered, &self.config_dir)?,
            HarnessNamer::AgentFile {
                origin,
                settings: own,
            } => {
                let trusted = settings_trusted(origin);
                let resolved = if trusted {
                    resolve(name, &self.config_dir)?
                } else {
                    resolve_offered(name, &self.offered, &self.config_dir).map_err(|error| {
                        format!(
                            "a {origin} agent file may name only a package harness.offered \
                             lists: {error}"
                        )
                    })?
                };
                if !own.is_empty() {
                    if trusted {
                        settings
                            .entry(resolved.program.name.clone())
                            .or_default()
                            .extend(own.clone());
                    } else {
                        notices.push(format!(
                            "the {origin} agent file's harness_settings were ignored: only your \
                             own agent files and the built-in ones configure a harness"
                        ));
                    }
                }
                resolved
            }
        };
        if !resolved.program.has_task() && resolved.program.turn_entry().is_none() {
            return Err(format!(
                "{} has neither a `@task` nor a `@turn` entry, so no subagent can start it",
                resolved.program.name
            ));
        }
        let (_, keys) = imperium_engine::ratio::Keys::fresh()?;
        let base = self.base.clone();
        Ok(imperium_engine::ratio::SubagentHarness {
            harness: imperium_engine::ratio::Harness {
                program: resolved.program,
                source: resolved.source,
                aliases: base.aliases,
                settings,
                headless: base.headless,
                cost_cap: base.cost_cap,
                token_cap: base.token_cap,
                card: base.card,
                watch: None,
                keys,
                journal: Arc::new(imperium_engine::ratio::MemoryJournal::default()),
                tape: None,
                store: Arc::default(),
                limits: base.limits,
            },
            notices,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder link where `at` is, to `target`: a symbolic link on Unix, a junction (which
    /// needs no privilege) on Windows.
    fn link_folder(target: &Path, at: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, at).unwrap();
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(at)
                .arg(target)
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
    }

    /// RatioHost stage 4 (carried from 1c): a package's files are reached by handle from its
    /// root; a folder on the way that is a link, and a name that matches only without regard to
    /// case, are refused.
    #[test]
    fn a_package_file_is_reached_by_handle_and_a_linked_folder_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("pkg");
        std::fs::create_dir_all(root.join("sub/deeper")).unwrap();
        std::fs::write(root.join("sub/deeper/a.ratio"), "a").unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        std::fs::write(elsewhere.path().join("b.ratio"), "b").unwrap();
        link_folder(elsewhere.path(), &root.join("linked"));
        let disk = DiskPackage {
            id: package_id(Source::User, "pkg").unwrap(),
            root,
            entry: RelPath::parse("main.ratio").unwrap(),
        };
        let rel = |p: &str| RelPath::parse(p).unwrap();
        assert_eq!(disk.open(&rel("sub/deeper/a.ratio"), 16), Ok(b"a".to_vec()));
        assert_eq!(
            disk.open(&rel("linked/b.ratio"), 16),
            Err(RegistryError::Link)
        );
        assert_eq!(
            disk.open(&rel("sub/missing.ratio"), 16),
            Err(RegistryError::NotFound)
        );
        assert_eq!(
            disk.open(&rel("Sub/deeper/a.ratio"), 16),
            Err(RegistryError::NotFound)
        );
        assert_eq!(
            disk.open(&rel("sub/deeper/a.ratio"), 0),
            Err(RegistryError::TooLarge)
        );
    }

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
    fn ratio(choice: Choice) -> Selection {
        match choice {
            Choice::Ratio(selection) => *selection,
            Choice::Native { .. } => panic!("native"),
        }
    }

    /// Copies the shipped consul into `<config>/harnesses/consul/` with another version.
    fn user_consul(home: &Path, version: &str) -> PathBuf {
        let folder = home.join("harnesses").join("consul");
        for (_, path, text) in SHIPPED.iter().filter(|(p, _, _)| *p == "consul") {
            let file = folder.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let mut text =
                text.replacen("version: \"0.1.0\"", &format!("version: \"{version}\""), 1);
            if *path == "main.ratio" {
                text.push_str(&format!("\nconst RH4_MARK = \"{version}\"\n"));
            }
            std::fs::write(file, text).unwrap();
        }
        folder
    }

    /// Emperor imports Consul, whose `@turn` entry is also `main.ratio::turn`. Ratio 0.7.0
    /// finds an entry within its own package, so Emperor's entry is Emperor's and it runs
    /// (RH-3); it was refused while Ratio found an entry by module path and name only.
    #[test]
    fn an_entry_another_package_shadows_is_run_as_its_own() {
        let home = tempfile::tempdir().unwrap();
        let (profiles, _) = profiles(home.path(), &[]);
        let empty = BTreeMap::new();
        let emperor = ratio(select("emperor", &profiles, &empty, home.path()).unwrap());
        let consul = ratio(select("consul", &profiles, &empty, home.path()).unwrap());
        assert_eq!(emperor.profile.as_deref(), Some("emperor"));
        assert_ne!(emperor.resolved.program.hash, consul.resolved.program.hash);
        assert!(select("user:emperor", &profiles, &empty, home.path()).is_ok());
        let listed = list(home.path(), &[]);
        let emperor = listed.iter().find(|l| l.name == "user:emperor").unwrap();
        assert!(emperor.has_turn && emperor.hash.is_some());
        assert!(emperor.diagnostics.is_none(), "{:?}", emperor.diagnostics);
        let consul = listed.iter().find(|l| l.name == "user:consul").unwrap();
        assert!(consul.has_turn && consul.diagnostics.is_none());
    }

    #[test]
    fn the_consul_profile_and_package_give_the_same_hash() {
        let home = tempfile::tempdir().unwrap();
        let (profiles, _) = profiles(home.path(), &[]);
        let empty = BTreeMap::new();
        let profile = ratio(select("consul", &profiles, &empty, home.path()).unwrap());
        let package = ratio(select("user:consul", &profiles, &empty, home.path()).unwrap());
        assert_eq!(profile.profile.as_deref(), Some("consul"));
        assert_eq!(profile.resolved.program.hash, package.resolved.program.hash);
        assert!(matches!(
            select("native", &profiles, &empty, home.path()).unwrap(),
            Choice::Native {
                profile: None,
                agent: None
            }
        ));
    }

    /// RatioHost D8: a selected profile hands over its `model`, `tools` and body with its
    /// harness, for a native profile and a Ratio one alike.
    #[test]
    fn a_selected_profile_carries_its_model_tools_and_body() {
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("careful.md"),
            "---\nname: careful\ndescription: d\ntools: Read\nmodel: fake:small\n\
             harness: ratio:user:consul\n---\nBe careful.\n",
        )
        .unwrap();
        std::fs::write(
            agents.join("reader.md"),
            "---\nname: reader\ndescription: d\ntools: Read\n---\nOnly read.\n",
        )
        .unwrap();
        let (all, _) = profiles(home.path(), &[]);
        let empty = BTreeMap::new();
        let careful = select("careful", &all, &empty, home.path()).unwrap();
        let agent = careful.agent().expect("the profile's file is carried");
        assert_eq!(agent.tools.as_deref(), Some(&["Read".to_owned()][..]));
        assert_eq!(agent.model.as_deref(), Some("fake:small"));
        assert!(agent.prompt.contains("Be careful."));
        assert_eq!(start_only(agent), Some("`tools`"));
        // An ordinary agent selected by name is the native loop with its file applied.
        match select("reader", &all, &empty, home.path()).unwrap() {
            Choice::Native { profile, agent } => {
                assert_eq!(profile.as_deref(), Some("reader"));
                assert_eq!(agent.unwrap().tools.as_deref().map(<[_]>::len), Some(1));
            }
            Choice::Ratio(_) => panic!("an ordinary agent runs the native loop"),
        }
        // The built-in profile carries nothing that would narrow the root.
        let consul = select("consul", &all, &empty, home.path()).unwrap();
        assert!(start_only(consul.agent().unwrap()).is_none());
    }

    /// A plain agent file named after a built-in harness profile cannot turn `--harness consul`
    /// into a native run; a file that names a `harness` replaces the built-in profile.
    #[test]
    fn a_plain_agent_does_not_shadow_a_harness_profile() {
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("consul.md"),
            "---\nname: consul\ndescription: a plain subagent\n---\nHelp.\n",
        )
        .unwrap();
        let (all, notices) = profiles(home.path(), &[]);
        assert!(
            notices.iter().any(|n| n.contains("cannot replace it")),
            "{notices:?}"
        );
        let empty = BTreeMap::new();
        let chosen = ratio(select("consul", &all, &empty, home.path()).unwrap());
        assert_eq!(chosen.profile_origin.as_deref(), Some("builtin"));
        assert_eq!(chosen.resolved.program.name, "user:consul");
        // With a `harness` of its own the file is a profile and replaces the built-in one.
        std::fs::write(
            agents.join("consul.md"),
            "---\nname: consul\ndescription: mine\nharness: ratio:user:consul\n---\nMine.\n",
        )
        .unwrap();
        let (all, notices) = profiles(home.path(), &[]);
        assert!(notices.is_empty(), "{notices:?}");
        let chosen = ratio(select("consul", &all, &empty, home.path()).unwrap());
        assert_eq!(chosen.profile_origin.as_deref(), Some("user"));
    }

    /// `<config>/harnesses/consul/` replaces the shipped package, `list` says which one runs,
    /// and a file changed after a selection does not change what that selection runs.
    #[test]
    fn the_users_folder_replaces_the_shipped_package_and_a_selection_is_pinned() {
        let home = tempfile::tempdir().unwrap();
        let shipped_hash = resolve("user:consul", home.path()).unwrap().program.hash;
        let folder = user_consul(home.path(), "9.0.0");
        let pinned = resolve("user:consul", home.path()).unwrap();
        assert_eq!(pinned.source, "user");
        assert_eq!(pinned.program.version.as_deref(), Some("9.0.0"));
        assert_ne!(pinned.program.hash, shipped_hash);
        let listed = list(home.path(), &["std:*".to_owned()]);
        let rows: Vec<_> = listed.iter().filter(|l| l.name == "user:consul").collect();
        assert_eq!(rows.len(), 2, "{listed:?}");
        let user = rows.iter().find(|l| l.source == "user").unwrap();
        let shipped = rows.iter().find(|l| l.source == "user (shipped)").unwrap();
        assert!(user.active && !shipped.active);
        assert_eq!(user.hash.as_deref(), Some(pinned.program.hash.as_str()));
        assert!(!user.offered, "only std:* is offered");
        assert!(listed.iter().any(|l| l.name == "std:default" && l.active));
        // Changed on disk: the pinned program is unchanged; a new selection sees the change.
        let main = folder.join("main.ratio");
        let text = std::fs::read_to_string(&main).unwrap();
        std::fs::write(&main, text.replace("9.0.0", "9.0.1")).unwrap();
        assert_eq!(pinned.program.version.as_deref(), Some("9.0.0"));
        let again = resolve("user:consul", home.path()).unwrap();
        assert_ne!(again.program.hash, pinned.program.hash);
        let (_, files) = source("user:consul", home.path()).unwrap();
        assert!(
            files
                .iter()
                .any(|f| f.path == "main.ratio" && f.text.contains("9.0.1"))
        );
        assert!(files.iter().any(|f| f.path == "methods.ratio"));
    }

    /// A model names only packages `harness.offered` matches, and never a file.
    #[test]
    fn a_model_cannot_name_a_package_outside_harness_offered() {
        let home = tempfile::tempdir().unwrap();
        let std_only = vec!["std:*".to_owned()];
        assert!(resolve_offered("consul", &std_only, home.path()).is_err());
        assert!(resolve_offered("user:consul", &std_only, home.path()).is_err());
        assert!(resolve_offered("std:default", &std_only, home.path()).is_ok());
        assert!(resolve_offered("default", &std_only, home.path()).is_ok());
        let consul = vec!["user:consul".to_owned()];
        assert!(resolve_offered("consul", &consul, home.path()).is_ok());
        assert!(resolve_offered("user:emperor", &consul, home.path()).is_err());
        let file = home.path().join("x.ratio");
        let all = vec!["user:*".to_owned(), "project:*".to_owned()];
        assert!(resolve_offered(&file.to_string_lossy(), &all, home.path()).is_err());
        assert!(
            !offered("user:consul", &["*".to_owned()]),
            "a bare * names no source"
        );
    }

    /// A user profile's `harness_settings` reach that package's settings; a plugin's or a
    /// project's are ignored with a notice.
    #[test]
    fn only_a_users_or_builtin_profile_configures_its_harness() {
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("careful.md"),
            "---\nname: careful\ndescription: d\nharness: ratio:user:consul\n\
             harness_settings:\n  methods: \"warrant,defeater\"\n---\nBody\n",
        )
        .unwrap();
        let mut plugin = imperium_extensions::builtin_profiles(&["consul"]).remove(0);
        plugin.name = "loud".into();
        plugin.origin = "plugin:p".into();
        plugin
            .harness_settings
            .insert("methods".into(), "everything".into());
        let (profiles, notices) = profiles(home.path(), &[plugin]);
        assert!(notices.is_empty(), "{notices:?}");
        let mut user_settings = BTreeMap::new();
        user_settings.insert(
            "user:consul".to_owned(),
            BTreeMap::from([("calculator".to_owned(), "x".to_owned())]),
        );
        let careful = ratio(select("careful", &profiles, &user_settings, home.path()).unwrap());
        let consul = &careful.settings["user:consul"];
        assert_eq!(consul["methods"], "warrant,defeater");
        assert_eq!(consul["calculator"], "x", "the user's own settings stay");
        assert!(careful.notices.is_empty());
        let loud = ratio(select("loud", &profiles, &user_settings, home.path()).unwrap());
        assert!(!loud.settings["user:consul"].contains_key("methods"));
        assert!(
            loud.notices[0].contains("were ignored"),
            "{:?}",
            loud.notices
        );
        // Another agent's selection of the package does not get the profile's settings.
        let plain = ratio(select("user:consul", &profiles, &user_settings, home.path()).unwrap());
        assert!(!plain.settings["user:consul"].contains_key("methods"));
    }

    /// A file loaded by path imports another `user:` package through the combined registry.
    fn subagents(home: &Path, enabled: bool, offered: &[&str]) -> SubagentRegistry {
        let settings: imperium_config::Settings =
            imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
                .settings()
                .unwrap();
        SubagentRegistry {
            config_dir: home.to_path_buf(),
            enabled,
            offered: offered.iter().map(|p| (*p).to_owned()).collect(),
            settings: BTreeMap::new(),
            base: HarnessBase::interactive(&settings),
        }
    }

    fn file_named<'a>(
        origin: &'a str,
        settings: &'a BTreeMap<String, String>,
    ) -> imperium_engine::ratio::HarnessNamer<'a> {
        imperium_engine::ratio::HarnessNamer::AgentFile { origin, settings }
    }

    /// RatioHost stage 6: what a subagent may run. Nothing without `ratio.enabled`; a model
    /// names only an offered package and never a file; the user's own agent file names any
    /// package; a project's or a plugin's file names only an offered one; plugins' and projects'
    /// packages never load before their stage, whoever names them.
    #[test]
    fn a_subagent_harness_is_refused_unless_enabled_offered_or_the_users_own() {
        use imperium_engine::ratio::{HarnessNamer, SubagentHarnesses};
        let home = tempfile::tempdir().unwrap();
        let none = BTreeMap::new();
        let refused = |registry: &SubagentRegistry, name: &str, by: HarnessNamer<'_>| {
            registry.resolve(name, by).err().unwrap_or_else(|| {
                panic!("{name} was not refused");
            })
        };

        let off = subagents(home.path(), false, &["std:*", "user:*"]);
        assert!(refused(&off, "std:default", HarnessNamer::Model).contains("ratio.enabled"));
        assert!(refused(&off, "user:aedile", file_named("user", &none)).contains("ratio.enabled"));

        let std_only = subagents(home.path(), true, &["std:*"]);
        let ran = std_only
            .resolve("std:default", HarnessNamer::Model)
            .unwrap();
        assert_eq!(ran.harness.program.name, "std:default");
        assert!(ran.harness.program.has_task());
        assert!(refused(&std_only, "user:aedile", HarnessNamer::Model).contains("harness.offered"));
        refused(&std_only, "no_such_package", HarnessNamer::Model);
        let file = home.path().join("harnesses").join("x.ratio");
        refused(&std_only, &file.to_string_lossy(), HarnessNamer::Model);
        // The user's own agent file and a built-in profile name what they like.
        let aedile = std_only
            .resolve("user:aedile", file_named("user", &none))
            .unwrap();
        assert_eq!(aedile.harness.program.name, "user:aedile");
        assert!(aedile.harness.program.has_task());
        std_only
            .resolve(
                "user:aedile",
                file_named(imperium_extensions::BUILTIN_ORIGIN, &none),
            )
            .unwrap();
        // A project's or a plugin's file names only an offered package.
        for origin in ["project", "plugin:acme", "pack:acme"] {
            let why = refused(&std_only, "user:aedile", file_named(origin, &none));
            assert!(why.contains("harness.offered"), "{origin}: {why}");
            std_only
                .resolve("std:default", file_named(origin, &none))
                .unwrap();
        }

        // Plugins' and projects' packages do not load yet, offered or not.
        let everything = subagents(
            home.path(),
            true,
            &["std:*", "user:*", "plugin:*", "project:*"],
        );
        for name in ["plugin:acme/worker", "project:worker"] {
            refused(&everything, name, HarnessNamer::Model);
            refused(&everything, name, file_named("user", &none));
            refused(&everything, name, file_named("project", &none));
        }
    }

    /// An agent file's `harness_settings` reach its subagent's package only when the file is the
    /// user's own or built in; a project's are ignored with a notice.
    #[test]
    fn only_a_users_agent_file_configures_its_subagents_harness() {
        use imperium_engine::ratio::SubagentHarnesses;
        let home = tempfile::tempdir().unwrap();
        let registry = subagents(home.path(), true, &["std:*", "user:*"]);
        let mut own = BTreeMap::new();
        own.insert("craft".to_owned(), "code".to_owned());
        let user = registry
            .resolve("user:aedile", file_named("user", &own))
            .unwrap();
        assert_eq!(
            user.harness.settings["user:aedile"]
                .get("craft")
                .map(String::as_str),
            Some("code")
        );
        assert!(user.notices.is_empty());
        let project = registry
            .resolve("user:aedile", file_named("project", &own))
            .unwrap();
        assert!(!project.harness.settings.contains_key("user:aedile"));
        assert!(
            project.notices[0].contains("ignored"),
            "{:?}",
            project.notices
        );
    }

    #[test]
    fn a_package_by_path_can_import_a_user_package() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("harnesses");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("wrapper.ratio");
        std::fs::write(
            &file,
            "meta { name: \"wrapper\", version: \"0.1.0\" }\n\
             import user:consul { PRINCEPS }\n",
        )
        .unwrap();
        let resolved = resolve(&file.to_string_lossy(), home.path());
        assert!(resolved.is_ok(), "{:?}", resolved.err());
    }
}

use super::*;

/// `llama-server` inside an installed build.
pub fn server_in(pack_dir: &Path) -> PathBuf {
    pack_dir
        .join("bin")
        .join(format!("llama-server{}", std::env::consts::EXE_SUFFIX))
}

/// The build to install: the configured backend on this platform, or for `auto` the one that
/// suits `hardware` best.
pub fn pack_for(backend: &str, hardware: &Hardware) -> String {
    packs_for(backend, hardware).swap_remove(0)
}

/// The builds to try, best first: for `auto` every backend of [`Hardware::backend_chain`],
/// otherwise just the configured one.
pub fn packs_for(backend: &str, hardware: &Hardware) -> Vec<String> {
    let platform = platform();
    match backend {
        "auto" | "" => hardware
            .backend_chain()
            .into_iter()
            .map(|backend| format!("{platform}-{backend}"))
            .collect(),
        backend => vec![format!("{platform}-{backend}")],
    }
}

/// Where Imperium's llama.cpp builds are installed, each laid out as `runtimes/llama.cpp/<build>/`
/// with its own `active.json`: the machine-wide folder ([`imperium_config::Paths::machine_dir`],
/// written only by an elevated install, see [`crate::runtime_shared`]) and the user's data folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roots {
    /// The machine-wide folder, such as `C:\Program Files\Imperium`; `None` for a
    /// self-contained home (`IMPERIUM_HOME`).
    pub shared: Option<PathBuf>,
    /// Whether builds are read from `shared`: its releases folder exists and only administrators
    /// can change it or any folder above it ([`crate::runtime_shared::admin_only`]). A
    /// machine-wide folder another account could have written is never run from.
    pub shared_trusted: bool,
    /// The user's data folder.
    pub user: PathBuf,
}

impl Roots {
    /// The roots of `paths`: its machine-wide folder, then its data folder.
    pub fn of(paths: &imperium_config::Paths) -> Roots {
        let shared = paths.machine_dir().map(Path::to_path_buf);
        let shared_trusted = shared.as_deref().is_some_and(|shared| {
            let releases = releases_root(shared);
            releases.is_dir()
                && crate::runtime_shared::admin_only(&releases, 1)
                    .inspect_err(|why| {
                        tracing::warn!(
                            folder = %releases.display(),
                            %why,
                            "the machine-wide llama.cpp folder is not administrators-only; not using it"
                        );
                    })
                    .is_ok()
        });
        Roots {
            shared,
            shared_trusted,
            user: paths.data_dir().to_path_buf(),
        }
    }

    /// Only the user's data folder.
    pub fn user_only(data_dir: &Path) -> Roots {
        Roots {
            shared: None,
            shared_trusted: false,
            user: data_dir.to_path_buf(),
        }
    }

    /// The machine-wide folder builds are read from, when it is trusted.
    pub fn readable_shared(&self) -> Option<&Path> {
        self.shared.as_deref().filter(|_| self.shared_trusted)
    }

    /// The release of an installed build's `llama-server` (machine-wide or the user's), such
    /// as `b12180`; `None` for one installed elsewhere.
    pub fn installed_ref(&self, server: &Path) -> Option<String> {
        self.shared
            .as_deref()
            .and_then(|shared| installed_ref(shared, server))
            .or_else(|| installed_ref(&self.user, server))
    }
}

/// The `llama-server` the settings name and its source: `custom` for `custom_path`, otherwise
/// the installed build [`installed_server`] picks across `roots`, or the best build's (missing)
/// path in the user's folder when none is installed.
pub fn server_path(
    settings: &LlamaCppSettings,
    roots: &Roots,
    hardware: &Hardware,
) -> (String, PathBuf) {
    if let Some(path) = settings.custom_path.as_deref() {
        return (SOURCE_CUSTOM.into(), path.to_path_buf());
    }
    let packs = packs_for(&settings.backend, hardware);
    installed_server(&packs, roots, settings.prefer_user_build)
        .map(|found| (found.pack, found.server))
        .unwrap_or_else(|| {
            let pack = packs[0].clone();
            let server = server_in(&pack_dir(&roots.user, &pack));
            (pack, server)
        })
}

/// An installed build [`installed_server`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub pack: String,
    pub release: String,
    pub server: PathBuf,
    /// Whether it is the machine-wide install.
    pub shared: bool,
}

/// The installed build to use: in each root the first build of `packs` (best first) for the
/// release its `active.json` names, then the pinned release, then (until that is installed) the
/// newest earlier one ([`installed_in`]). The machine-wide build, when one is installed in a
/// trusted folder ([`Roots::readable_shared`]), wins over every build of the user's own, so one
/// shared install serves every account; the user's builds are used only without one, or first
/// when the user chose so (`runtime.llamacpp.prefer_user_build`, `prefer_user`).
pub fn installed_server(packs: &[String], roots: &Roots, prefer_user: bool) -> Option<Found> {
    let shared = || {
        roots
            .readable_shared()
            .and_then(|root| installed_in(packs, root))
            .map(|(pack, release, server)| Found {
                pack,
                release,
                server,
                shared: true,
            })
    };
    let user = || {
        installed_in(packs, &roots.user).map(|(pack, release, server)| Found {
            pack,
            release,
            server,
            shared: false,
        })
    };
    if prefer_user {
        user().or_else(shared)
    } else {
        shared().or_else(user)
    }
}

/// The first installed build of `packs` under `root` (a data folder or the machine-wide folder):
/// for the release `active.json` names, then the pinned release, then (until it is installed)
/// the newest earlier one. Its build, release and `llama-server`.
pub(super) fn installed_in(packs: &[String], root: &Path) -> Option<(String, String, PathBuf)> {
    let current = llama_cpp_ref();
    let releases = read_active(root)
        .map(|active| active.release)
        .into_iter()
        .chain(std::iter::once(current.to_string()))
        .chain(
            installed_refs(root)
                .into_iter()
                .filter(|name| ref_build(name) < ref_build(current)),
        );
    releases
        .flat_map(|release| {
            let dir = releases_root(root).join(&release);
            packs
                .iter()
                .map(move |pack| {
                    (
                        pack.clone(),
                        release.clone(),
                        server_in(&dir.join(archive_name(pack))),
                    )
                })
                .collect::<Vec<_>>()
        })
        .find(|(_, _, server)| server.is_file())
}

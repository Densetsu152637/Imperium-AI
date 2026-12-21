use super::*;

/// Where an install ended up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    /// The build, with the `llama-server` it is used from.
    pub installed: Installed,
    /// Whether it is the machine-wide install.
    pub shared: bool,
    /// Where it went and, for the user's own folder, why: for the install's message.
    pub note: String,
}

/// Installs the first of `packs` from `release` that works here ([`install_first_working`],
/// checked with `verify`) and switches to it: machine-wide when `roots` has a machine-wide
/// folder and this process may write it or `elevation` succeeds, otherwise in the user's data
/// folder. The build is downloaded, verified and smoke-tested as the user in
/// `<data>/runtimes/machine-staging` first. Nothing the user had installed before is removed.
/// A release older than the machine-wide build in use goes machine-wide only when `rollback`
/// says the user asked to roll that build back for every user; otherwise it is the user's own.
#[allow(clippy::too_many_arguments)]
pub async fn install_for_machine(
    http: &reqwest::Client,
    release: &Release,
    roots: &Roots,
    packs: &[String],
    verify: Verify<'_>,
    progress: Progress<'_>,
    elevation: Elevation,
    rollback: bool,
) -> Result<Placed, InstallError> {
    let Some(machine_dir) = roots.shared.clone() else {
        let installed =
            install_first_working(http, release, &roots.user, packs, verify, progress).await?;
        switch_user(&roots.user, &installed)?;
        return Ok(Placed {
            installed,
            shared: false,
            note: "installed for this user only: a self-contained IMPERIUM_HOME has no \
                   machine-wide folder"
                .into(),
        });
    };
    let staging = roots.user.join("runtimes").join(STAGING);
    let _ = std::fs::remove_dir_all(&staging);
    let place = Place::KeepArchives(staging.clone());
    let installed = install_first_working_at(http, release, &place, packs, verify, progress).await;
    let mut installed = match installed {
        Ok(installed) => installed,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(error);
        }
    };
    let build = pack_dir_in(&staging, &installed.release, &installed.pack);
    let to_machine = match select(release, &installed.pack) {
        None => Err(format!(
            "llama.cpp {} has no {} build",
            installed.release, installed.pack
        )),
        Some(selection) => {
            let archives = kept_archives(&staging, &installed.pack);
            let (build, machine_dir) = (build.clone(), machine_dir.clone());
            tokio::task::spawn_blocking(move || {
                promote_or_elevate(
                    &build,
                    &selection,
                    &archives,
                    &machine_dir,
                    elevation,
                    rollback,
                )
            })
            .await
            .unwrap_or_else(|error| Err(error.to_string()))
        }
    };
    let placed = match to_machine {
        Ok(server) => {
            installed.server = server;
            Ok(Placed {
                installed,
                shared: true,
                note: format!(
                    "installed machine-wide in {}, for every user and for other tools that take \
                     a llama-server path",
                    releases_root(&machine_dir).display()
                ),
            })
        }
        Err(why) => {
            tracing::info!(%why, "llama.cpp not installed machine-wide; keeping it for this user");
            keep_for_user(&build, &roots.user, &installed).map(|server| {
                installed.server = server;
                let shadowed = if roots
                    .readable_shared()
                    .is_some_and(|shared| read_active(shared).is_some())
                {
                    "; the machine-wide build stays the one used until an administrator updates \
                     it, or runtime.llamacpp.prefer_user_build is on"
                } else {
                    ""
                };
                Placed {
                    installed,
                    shared: false,
                    note: format!(
                        "installed for this user only, not machine-wide: {why}{shadowed}"
                    ),
                }
            })
        }
    };
    let _ = std::fs::remove_dir_all(&staging);
    placed
}

pub(super) fn switch_user(data_dir: &Path, installed: &Installed) -> Result<(), InstallError> {
    activate(data_dir, &installed.release).map_err(|error| {
        InstallError::Io(
            format!(
                "{} is installed but could not be switched to",
                installed.release
            ),
            error,
        )
    })
}

/// Moves the staged `build` into the user's data folder and switches to it there.
pub(super) fn keep_for_user(
    build: &Path,
    data_dir: &Path,
    installed: &Installed,
) -> Result<PathBuf, InstallError> {
    let target = pack_dir_in(data_dir, &installed.release, &installed.pack);
    let _ = std::fs::remove_dir_all(&target);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| InstallError::Io(parent.display().to_string(), error))?;
    }
    std::fs::rename(build, &target)
        .map_err(|error| InstallError::Io(target.display().to_string(), error))?;
    switch_user(data_dir, installed)?;
    Ok(server_in(&target))
}

/// Puts `selection`'s build machine-wide from the verified `archives`: in this process when it
/// may write there, else through `elevation`, and only when the program it would run elevated
/// is administrators-only. A release older than the machine-wide build in use goes there only
/// when `rollback` says the user asked for it, and then the elevated command line says so.
/// Afterwards the build in place must hold exactly the files of the `build` this user verified
/// and smoke-tested, and be the one `active.json` names.
pub(super) fn promote_or_elevate(
    build: &Path,
    selection: &Selection,
    archives: &Path,
    machine_dir: &Path,
    elevation: Elevation,
    rollback: bool,
) -> Result<PathBuf, String> {
    let older_than = older_than_active(machine_dir, &selection.release);
    if let Some(active) = &older_than
        && !rollback
    {
        return Err(format!(
            "the machine-wide build {active} is newer than {} (to roll it back for every user, \
             install with --rollback)",
            selection.release
        ));
    }
    match promote(selection, archives, machine_dir, elevation.secure, rollback) {
        Ok(server) => return Ok(server),
        Err(error) if error.needs_elevation() => {}
        Err(error) => return Err(error.to_string()),
    }
    (elevation.program_trusted)().map_err(|why| format!("{PER_MACHINE} ({why})"))?;
    if let Some(active) = &older_than {
        tracing::warn!(
            "asking an administrator to roll the machine-wide llama.cpp back from {active} to {}",
            selection.release
        );
    }
    // `--rollback` only for a release that is older (and so only when the user asked for it).
    let promotion = Promotion {
        release: selection.release.clone(),
        pack: selection.pack.clone(),
        to: machine_dir.to_path_buf(),
        archives: archives.to_path_buf(),
        rollback: older_than.is_some(),
    };
    (elevation.run)(&promotion)?;
    let target = pack_dir_in(machine_dir, &selection.release, &selection.pack);
    let expected = tree_digests(build).map_err(|error| error.to_string())?;
    let found = tree_digests(&target).map_err(|error| error.to_string())?;
    if found != expected {
        return Err("the machine-wide build differs from the one verified here".into());
    }
    if read_active(machine_dir).is_none_or(|active| active.release != selection.release) {
        return Err("the machine-wide install was not switched to the new build".into());
    }
    Ok(server_in(&target))
}

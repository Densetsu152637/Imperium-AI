use super::*;

/// Where `runtime.update` puts the new build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Route {
    /// Under the data folder beside Imperium's other builds; the one in use stays for rollback.
    Managed,
    /// A new folder in this folder, next to the llama.cpp folder `custom_path` names.
    Beside(PathBuf),
    /// Updated another way; the text says how.
    Unsupported(String),
}

/// Where an update of the server `resolved` names goes. Imperium's own build and a server found
/// on this machine (which Imperium's build is then preferred over) update under the data
/// folder. A `custom_path` outside Imperium's folders is never modified: its update goes beside
/// it, or, for a package manager's or LM Studio's install, is left to them.
pub(crate) fn route(state: &DaemonState, resolved: &Resolved) -> Route {
    if resolved.source != SOURCE_CUSTOM {
        return Route::Managed;
    }
    let kind = kind(state, resolved);
    if let Some(command) = upgrade_command(&kind, cfg!(windows)) {
        return Route::Unsupported(format!(
            "{} was installed with {}; update it with `{}` (the Update button in Local models \
             runs it)",
            resolved.server.display(),
            kind.name(),
            command.join(" ")
        ));
    }
    match kind {
        InstallKind::Managed => Route::Unsupported(
            "runtime.llamacpp.custom_path names one of Imperium's own builds; run `imperium \
             runtime use` (with no path) to go back to the installed runtime, which `imperium \
             runtime update` keeps current"
                .into(),
        ),
        InstallKind::LmStudio => {
            Route::Unsupported("LM Studio's own llama.cpp backends are updated by LM Studio".into())
        }
        _ => match beside_container(&resolved.server) {
            Ok(container) => Route::Beside(container),
            Err(why) => Route::Unsupported(format!(
                "{why}; run `imperium runtime use` (with no path) to use Imperium's own build, \
                 which `imperium runtime update` keeps current"
            )),
        },
    }
}

/// When a check for a newer release last failed (Unix seconds; 0 for never), so a machine
/// without a connection is not asked again for an hour.
pub(super) static CHECK_FAILED_AT: AtomicU64 = AtomicU64::new(0);
pub(super) const RETRY_AFTER_FAILURE_S: u64 = 60 * 60;

pub(super) fn check_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default()
}

/// The llama.cpp build number of the server in use: its release folder when Imperium installed
/// it, else its `--version`.
pub(crate) async fn current_build(
    state: &DaemonState,
    resolved: &Resolved,
    hardware: &Hardware,
) -> Option<u64> {
    if let Some(release) = state.runtime_roots().installed_ref(&resolved.server) {
        return ref_build(&release);
    }
    if !resolved.server.is_file() {
        return None;
    }
    let check = match resolved.check.clone() {
        Some(check) => check,
        None => runtime_check::check(&resolved.server, hardware).await,
    };
    build_number(check.version.as_deref())
}

/// `runtime.check_update`: reads llama.cpp's latest release from GitHub when a check is due
/// (once a day, and only with `runtime.llamacpp.check_updates` on) or `force`d by the user, and
/// says what updating the server in use would download. Nothing is downloaded.
pub(crate) async fn check_update(
    state: Arc<DaemonState>,
    force: bool,
) -> Result<RuntimeUpdateCheck, ErrorObject> {
    crate::onboarding::require_local_on(&state, "checking for a llama.cpp update")?;
    let settings = state.settings();
    let enabled = settings.runtime.llamacpp.check_updates;
    let data_dir = state.data_dir().to_path_buf();
    let mut cached = read_cache(&data_dir);
    let now = now_s();
    let failed_at = CHECK_FAILED_AT.load(Ordering::Relaxed);
    let recently_failed = failed_at != 0 && now.saturating_sub(failed_at) < RETRY_AFTER_FAILURE_S;
    if force || (enabled && due(cached.as_ref(), now) && !recently_failed) {
        match fetch_latest(&check_client(), GITHUB_API).await {
            Ok(release) => {
                let checked = Checked {
                    checked_at: now,
                    release,
                };
                if let Err(error) = write_cache(&data_dir, &checked) {
                    tracing::debug!(%error, "the llama.cpp update check was not kept");
                }
                cached = Some(checked);
            }
            Err(error) => {
                CHECK_FAILED_AT.store(now, Ordering::Relaxed);
                if force {
                    return Err(ErrorObject::new(
                        codes::INTERNAL_ERROR,
                        format!("could not read llama.cpp's latest release: {error}"),
                    ));
                }
                tracing::debug!(%error, "no check for a llama.cpp update was possible");
            }
        }
    }
    let hardware = crate::onboarding::hardware(&state).await;
    let resolved = resolve(
        &settings.runtime.llamacpp,
        &state.runtime_roots(),
        &hardware,
        home_dir().as_deref(),
    )
    .await;
    let current = current_build(&state, &resolved, &hardware).await;
    Ok(describe(
        &state,
        &resolved,
        current,
        &hardware,
        cached.as_ref(),
        enabled,
    ))
}

/// What the last check found, for the server `resolved` names at build `current`: the newest
/// release, whether it is newer, where an update would go and what it would download.
pub(crate) fn describe(
    state: &DaemonState,
    resolved: &Resolved,
    current: Option<u64>,
    hardware: &Hardware,
    checked: Option<&Checked>,
    enabled: bool,
) -> RuntimeUpdateCheck {
    let settings = state.settings();
    let route = route(state, resolved);
    let latest = checked.map(|checked| checked.release.tag_name.clone());
    let packs = update_packs(&settings.runtime.llamacpp.backend, hardware);
    let planned = checked.map(|checked| plan(&checked.release, &packs, GITHUB_API));
    let usable = planned.as_ref().and_then(|planned| planned.as_ref().ok());
    let newer_build = latest.as_deref().is_some_and(|tag| newer(tag, current));
    let supported = !matches!(route, Route::Unsupported(_));
    // Machine-wide (after an administrator prompt naming the release and the folder) when it
    // can be, else the user's folder.
    let machine_wide = matches!(route, Route::Managed)
        .then(|| machine_wide_offer(&state.runtime_roots()).ok())
        .flatten();
    let target_dir = latest.as_deref().and_then(|tag| match &route {
        Route::Managed => Some(
            machine_wide
                .clone()
                .unwrap_or_else(|| releases_root(state.data_dir()))
                .join(tag),
        ),
        Route::Beside(container) => Some(container.join(tag)),
        Route::Unsupported(_) => None,
    });
    let message = match (&route, &planned) {
        (Route::Unsupported(why), _) => Some(why.clone()),
        (_, None) if enabled => Some("No check for a newer llama.cpp has been made yet.".into()),
        (_, None) => Some(
            "Checking for updates is off (runtime.llamacpp.check_updates); `imperium runtime \
             update` still looks when you run it."
                .into(),
        ),
        (_, Some(Err(error))) => Some(format!(
            "llama.cpp {} cannot be installed here: {error}",
            latest.as_deref().unwrap_or("latest")
        )),
        (_, Some(Ok(_))) if !newer_build => Some(match current {
            Some(build) => format!("llama.cpp b{build} is up to date."),
            None => "No llama.cpp build is installed to update; install one first.".into(),
        }),
        _ => None,
    };
    RuntimeUpdateCheck {
        enabled,
        checked_at: checked.map(|checked| checked.checked_at),
        latest,
        current: current.map(|build| format!("b{build}")),
        available: newer_build && supported && usable.is_some(),
        target: match route {
            Route::Managed if machine_wide.is_some() => "machine",
            Route::Managed => "managed",
            Route::Beside(_) => "beside",
            Route::Unsupported(_) => "unsupported",
        }
        .into(),
        target_dir: target_dir.map(|dir| dir.display().to_string()),
        pack: usable.map(|usable| usable.pack.clone()),
        bytes: usable.map(|usable| usable.bytes),
        digests: usable
            .map(|usable| usable.digests.clone())
            .unwrap_or_default(),
        source: imperium_local::runtime_release::SOURCE.into(),
        message,
    }
}

/// `runtime.update`: installs llama.cpp's latest release beside the build in use, smoke-tests
/// it, and switches to it (for a `custom_path` outside Imperium's folders, in a sibling folder
/// that `custom_path` is then pointed at). It runs in the background, reporting
/// `runtime.install_progress`. The call is the user's yes; the old build or folder is left as
/// it was.
pub(crate) async fn update(
    state: Arc<DaemonState>,
    approved: String,
    exact: bool,
) -> Result<RuntimeInstallJob, ErrorObject> {
    crate::onboarding::require_local_on(&state, "updating the llama.cpp runtime")?;
    if !valid_ref(&approved) {
        return Err(ErrorObject::new(
            codes::INVALID_PARAMS,
            "name the release you approved, such as b12900 (runtime.check_update shows it)",
        ));
    }
    let hardware = crate::onboarding::hardware(&state).await;
    let settings = state.settings();
    let resolved = resolve(
        &settings.runtime.llamacpp,
        &state.runtime_roots(),
        &hardware,
        home_dir().as_deref(),
    )
    .await;
    let route = route(&state, &resolved);
    if let Route::Unsupported(why) = &route {
        return Err(ErrorObject::new(codes::INVALID_PARAMS, why.clone()));
    }
    let packs = update_packs(&settings.runtime.llamacpp.backend, &hardware);
    let job = match crate::onboarding::begin_job(&state, &packs[0]) {
        Ok(job) => job,
        Err(running) => return Ok(running),
    };
    let updating = Arc::clone(&state);
    tokio::spawn(async move {
        let state = updating;
        match run_update(
            &state, route, &hardware, &packs, &resolved, &approved, exact,
        )
        .await
        {
            Ok(message) => crate::onboarding::finish_job(&state, true, message),
            Err(why) => {
                tracing::warn!(%why, "llama.cpp was not updated");
                crate::onboarding::finish_job(&state, false, why);
            }
        }
    });
    Ok(job)
}

/// The work of [`update`]; the text of its result is the job's message.
pub(super) async fn run_update(
    state: &Arc<DaemonState>,
    route: Route,
    hardware: &Hardware,
    packs: &[String],
    resolved: &Resolved,
    approved: &str,
    exact: bool,
) -> Result<String, String> {
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .build()
        .unwrap_or_default();
    // Exactly the release the user was shown and approved; if the latest moved, nothing
    // is downloaded.
    let fetched = if exact {
        fetch_exact(&http, GITHUB_API, approved).await
    } else {
        fetch_approved(&http, GITHUB_API, approved).await
    };
    let release = fetched.map_err(|error| error.to_string())?;
    let data_dir = state.data_dir().to_path_buf();
    if !exact {
        // What was read is the latest: a release chosen by tag says nothing about it.
        let _ = write_cache(
            &data_dir,
            &Checked {
                checked_at: now_s(),
                release: release.clone(),
            },
        );
    }
    let current = current_build(state, resolved, hardware).await;
    // A release chosen by tag may be an older one; only the build in use itself is refused.
    let stale = if exact {
        ref_build(&release.tag_name) == current
    } else {
        !newer(&release.tag_name, current)
    };
    if let Some(build) = current
        && stale
    {
        return Ok(format!(
            "llama.cpp b{build} is already {} (the release is {})",
            if exact { "installed" } else { "up to date" },
            release.tag_name
        ));
    }
    let planned = plan(&release, packs, GITHUB_API).map_err(|error| error.to_string())?;
    tracing::info!(
        release = %planned.release,
        pack = %planned.pack,
        bytes = planned.bytes,
        "updating llama.cpp"
    );
    let progress = crate::onboarding::job_progress(Arc::clone(state));
    // An update never trades a working GPU build for one that does not see the GPU.
    let verify = smoke_test(hardware, current.is_some());
    let installed = match route {
        Route::Managed => {
            // Machine-wide after one administrator prompt, else for this user only; the
            // build used before stays where it is either way.
            let placed = install_for_machine(
                &http,
                &release,
                &state.runtime_roots(),
                packs,
                &verify,
                &progress,
                ELEVATE_WITH_HELPER,
                // An update installs only a newer release: never a rollback.
                false,
            )
            .await
            .map_err(|error| error.to_string())?;
            crate::onboarding::apply_server(state);
            return Ok(format!(
                "{} ({})",
                placed.installed.server.display(),
                placed.note
            ));
        }
        Route::Beside(container) => {
            let installed = install_first_working_at(
                &http,
                &release,
                &Place::Beside(container),
                packs,
                &verify,
                &progress,
            )
            .await
            .map_err(|error| error.to_string())?;
            // Imperium's own verified build from now on, outside its folders: guarded like
            // `<data>/runtimes` before the daemon is pointed at it.
            guard_beside_build(&installed.server);
            crate::onboarding::use_custom_server(state, &installed.server)
                .map_err(|error| error.message)?;
            installed
        }
        Route::Unsupported(why) => return Err(why),
    };
    Ok(installed.server.display().to_string())
}

/// The build folder `server` is in when it is laid out as `runtime.update` installs a build
/// beside the user's own llama.cpp folders ([`Route::Beside`]): `<parent>/b<digits>/bin/llama-server`.
pub(crate) fn beside_build(server: &Path) -> Option<PathBuf> {
    let bin = server.parent()?;
    if !bin.file_name()?.eq_ignore_ascii_case("bin") {
        return None;
    }
    let build = bin.parent()?;
    valid_ref(&build.file_name()?.to_string_lossy()).then(|| build.to_path_buf())
}

/// Guards a build of [`beside_build`] as `<data>/runtimes` is guarded: file tools never write
/// into it, in any mode, a command that names it asks every time, and the OS and container
/// tiers mount it read-only for every command. Called when an update installs one and, for the
/// configured `runtime.llamacpp.custom_path`, when the daemon starts; a build folder that is not
/// there is left alone (the command tiers would refuse every command while a guarded folder is
/// missing). A folder of the user's own laid out the same way is guarded too: it holds the
/// binary the daemon launches.
pub(crate) fn guard_beside_build(server: &Path) {
    if let Some(build) = beside_build(server).filter(|build| build.is_dir()) {
        imperium_policy::permissions::refuse_writes_under(&build);
        imperium_policy::permissions::guard_commands_naming(&build);
        imperium_tools::guard_from_commands([build]);
    }
}

/// Runs `command`; whether it succeeded and the last lines it printed.
pub(super) async fn run(command: &[String]) -> (bool, String) {
    let Some((program, args)) = command.split_first() else {
        return (false, "no command".into());
    };
    let mut process = tokio::process::Command::new(program);
    process
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        process.creation_flags(CREATE_NO_WINDOW);
    }
    let child = match process.spawn() {
        Ok(child) => child,
        Err(error) => return (false, format!("could not run {program}: {error}")),
    };
    match tokio::time::timeout(UPDATE_TIMEOUT, child.wait_with_output()).await {
        Err(_) => (
            false,
            format!(
                "{program} did not finish within {} s",
                UPDATE_TIMEOUT.as_secs()
            ),
        ),
        Ok(Err(error)) => (false, format!("{program} failed: {error}")),
        Ok(Ok(output)) => {
            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
            text.push_str(&String::from_utf8_lossy(&output.stderr));
            (output.status.success(), tail(&text, OUTPUT_LINES))
        }
    }
}

/// The last `lines` non-empty lines of `text`.
pub(super) fn tail(text: &str, lines: usize) -> String {
    let kept: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();
    kept[kept.len().saturating_sub(lines)..].join("\n")
}

/// The backend models run on, in words, for `runtime.status`.
pub(crate) fn backend_label(resolved: &Resolved, devices: &[(String, bool)]) -> String {
    if resolved.source == SOURCE_PACK {
        return pack_backend(&resolved.pack);
    }
    let gpu = devices
        .iter()
        .find(|(_, gpu)| *gpu)
        .map(|(id, _)| id.to_ascii_uppercase());
    match gpu {
        Some(id) if id.starts_with("CUDA") => "CUDA".into(),
        Some(id) if id.starts_with("VULKAN") => "Vulkan".into(),
        Some(id) if id.starts_with("ROCM") => "ROCm".into(),
        Some(id) if id.starts_with("MTL") || id.starts_with("METAL") => "Metal".into(),
        Some(id) => id
            .trim_end_matches(|c: char| c.is_ascii_digit())
            .to_string(),
        None => "CPU".into(),
    }
}

/// `windows-x64-cuda13` as `CUDA 13`.
pub(super) fn pack_backend(pack: &str) -> String {
    match pack.rsplit('-').next().unwrap_or_default() {
        "cuda13" => "CUDA 13".into(),
        "cuda12" => "CUDA 12".into(),
        "vulkan" => "Vulkan".into(),
        "rocm" => "ROCm".into(),
        "metal" => "Metal".into(),
        _ => "CPU".into(),
    }
}

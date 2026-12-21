use super::*;

/// How a build is put machine-wide when this process may not write there.
#[derive(Clone, Copy)]
pub struct Elevation {
    /// `Ok` when the program the elevated run starts is administrators-only, else why not
    /// ([`program_admin_only`]); without it nothing is run elevated.
    pub program_trusted: fn() -> Result<(), String>,
    /// Runs the elevated copy; `Ok` once it exited successfully, else why it did not
    /// (declined, no administrator, not supported here).
    pub run: fn(&Promotion) -> Result<(), String>,
    /// Secures and checks the machine-wide `runtimes` folder (in this process's own attempt).
    pub secure: Secure,
}

/// [`Elevation`] through the daemon's own executable: a UAC prompt on Windows, `pkexec` on
/// Linux. macOS has no elevated install yet.
pub const ELEVATE_WITH_HELPER: Elevation = Elevation {
    program_trusted: program_admin_only,
    run: elevate_with_helper,
    secure: secure_machine_folder,
};

/// Starts `imperium-core runtime-promote` elevated for `promotion`, from the path
/// [`trusted_program`] checked just before.
pub fn elevate_with_helper(promotion: &Promotion) -> Result<(), String> {
    let exe = trusted_program().map_err(|why| format!("{PER_MACHINE} ({why})"))?;
    let mut args: Vec<OsString> = vec![HELPER_ARG.into()];
    args.extend(promotion.args());
    let args: Vec<&std::ffi::OsStr> = args.iter().map(OsString::as_os_str).collect();
    elevated(&exe, &args)
}

#[cfg(windows)]
pub(super) fn elevated(exe: &Path, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    match imperium_ipc::run_elevated(exe, args) {
        Ok(imperium_ipc::Elevated::Exited(0)) => Ok(()),
        Ok(imperium_ipc::Elevated::Exited(code)) => Err(PromoteError::describe_exit(code.into())),
        Ok(imperium_ipc::Elevated::Declined) => Err("the administrator prompt was declined".into()),
        Err(error) => Err(format!(
            "the administrator prompt could not be shown: {error}"
        )),
    }
}

#[cfg(target_os = "linux")]
pub(super) fn elevated(exe: &Path, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let pkexec = Path::new("/usr/bin/pkexec");
    if !pkexec.is_file() {
        return Err("pkexec is not installed, so nothing can be installed machine-wide".into());
    }
    let status = std::process::Command::new(pkexec)
        .arg(exe)
        .args(args)
        .stdin(std::process::Stdio::null())
        .status()
        .map_err(|error| format!("pkexec could not run: {error}"))?;
    match status.code() {
        Some(0) => Ok(()),
        // pkexec's own codes: not authorised or dismissed (126), no authentication agent (127).
        Some(126) => Err("the administrator prompt was declined".into()),
        Some(127) => Err("no administrator prompt could be shown (no polkit agent)".into()),
        Some(code) => Err(PromoteError::describe_exit(code.into())),
        None => Err("the elevated install was stopped".into()),
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn elevated(_: &Path, _: &[&std::ffi::OsStr]) -> Result<(), String> {
    Err("this OS has no elevated install yet".into())
}

/// Why machine-wide runtimes need a per-machine Imperium, for messages.
pub(super) const PER_MACHINE: &str = "machine-wide runtimes need Imperium installed for all users \
                           (per-machine), and this Imperium is installed for one user";

/// Where an install of `release` would go machine-wide, for the approval text: the machine-wide
/// releases folder, after an administrator prompt; or why the install stays the user's own.
pub fn machine_wide_offer(roots: &Roots) -> Result<PathBuf, String> {
    let Some(shared) = roots.shared.as_deref() else {
        return Err("a self-contained IMPERIUM_HOME has no machine-wide folder".into());
    };
    if cfg!(not(any(windows, target_os = "linux"))) {
        return Err("this OS has no elevated install yet".into());
    }
    program_admin_only().map_err(|why| format!("{PER_MACHINE} ({why})"))?;
    Ok(releases_root(shared))
}

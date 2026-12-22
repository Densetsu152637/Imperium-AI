//! The `NO_READ_UP` labels on the daemon's folders.
//!
//! The worker runs at Low integrity. A Low process may read any file whose mandatory label does
//! not forbid it, and Windows gives files no label by default (an implicit Medium `NO_WRITE_UP`),
//! so without this an escaped worker could read the endpoint file and its token, the secret
//! store, journals, memory and the MCP servers' plaintext settings. [`apply`] sets one inheritable
//! Medium `NO_READ_UP` label (object and container inherit) on each folder it is given (the data
//! folder, the config folder and the environments' working folders), so everything in them,
//! including files created or renamed into them later, is unreadable to a Low process.
//!
//! The worker runs in an AppContainer too, and the label alone does not stop an
//! AppContainer process: at Low it read files under the Medium `NO_READ_UP` label whose access
//! list granted its package SID (seen in CI; a plain Low process was refused the same files). So
//! each folder's access list is also closed to the worker's container
//! ([`appcontainer::close_to_containers`]): protected from what the folders above it pass down,
//! with no allow entry for `ALL APPLICATION PACKAGES`, `ALL RESTRICTED APPLICATION PACKAGES` or
//! the worker's package SID, so files created later inherit no entry that lets the worker in,
//! whatever the folders above grant. Another container's grant (the CAS container's on its
//! runtime folder) is kept: it does not reach the worker.
//!
//! When they are set, Windows propagates them to what the folder holds, and every file and folder
//! in it is then read back: one without the label or whose access list still lets the worker's
//! container in (an entry of its own, or one the user may not change) fails the whole call, naming
//! its path, and code mode is unavailable until it is fixed ([`status`]). Only when all of them
//! passed does the folder's own access list get an entry that says so
//! ([`appcontainer::finish_closing`]). A folder with that entry is left alone, so a normal start
//! costs two reads per folder; one without it is set and read back again, so neither a failed call
//! nor a daemon that ended halfway is taken for a finished one at the next start. The fast path
//! reads only the folder itself, so an entry added to a file inside it later (by hand, say) is not
//! noticed until the folder is set again. While a call is under way
//! ([`begin`]), code mode is unavailable too, so no worker starts while a moved root is being
//! labelled.

use std::{
    io,
    path::{Path, PathBuf},
    ptr,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::{
        ACL,
        Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
        },
        DACL_SECURITY_INFORMATION, GetSecurityDescriptorSacl, LABEL_SECURITY_INFORMATION,
        OBJECT_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    },
};

use super::{Descriptor, appcontainer, wide};

/// Medium integrity, `NO_READ_UP` and `NO_WRITE_UP`, inherited by files and folders.
pub const NO_READ_UP_LABEL: &str = "S:(ML;OICI;NWNR;;;ME)";

/// What [`apply`] did to one folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Labelled {
    /// An earlier call finished the folder (label, closed access list, everything in it checked);
    /// nothing was written.
    Already,
    /// The label and the closed access list were set and found on everything the folder holds.
    Set,
}

/// The outcome of every [`apply`] so far: `None` before the first.
static STATUS: Mutex<Option<Result<(), String>>> = Mutex::new(None);

/// How many labelling calls are under way ([`begin`]).
static PENDING: AtomicUsize = AtomicUsize::new(0);

/// A labelling call under way: until it is dropped, [`status`] reports code mode unavailable.
#[derive(Debug)]
pub struct Pending(());

impl Drop for Pending {
    fn drop(&mut self) {
        PENDING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Marks a labelling call as under way, before it starts (the caller holds the guard while it
/// runs [`apply`], on another thread if it likes), so no worker starts in between.
#[must_use]
pub fn begin() -> Pending {
    PENDING.fetch_add(1, Ordering::SeqCst);
    Pending(())
}

/// Whether the daemon's folders carry their labels, so a worker may start. An error is the reason
/// code mode is unavailable; it names the path that could not be labelled.
pub fn status() -> Result<(), String> {
    if PENDING.load(Ordering::SeqCst) != 0 {
        return Err("the daemon is labelling its folders".to_owned());
    }
    match &*STATUS.lock().unwrap_or_else(PoisonError::into_inner) {
        None => Err("the daemon has not labelled its folders yet".to_owned()),
        Some(result) => result.clone(),
    }
}

/// Labels each folder (made first if it does not exist) and records the outcome for
/// [`status`]. A failure stays recorded until the daemon restarts, even if a later call
/// succeeds for other folders.
pub fn apply(folders: &[PathBuf]) -> Result<Vec<(PathBuf, Labelled)>, String> {
    let result = appcontainer::Closing::current().and_then(|closing| {
        folders
            .iter()
            .map(|folder| label_folder(folder, &closing).map(|done| (folder.clone(), done)))
            .collect::<Result<Vec<_>, String>>()
    });
    record(result.as_ref().map(|_| ()).map_err(Clone::clone));
    result
}

/// Records that folders which need their labels could not be given them because [`apply`] never
/// ran (its thread did not start, say), so an earlier success for other folders does not stand
/// for them. As a failure of [`apply`], it stays recorded until the daemon restarts.
pub fn record_failure(reason: String) {
    record(Err(reason));
}

fn record(outcome: Result<(), String>) {
    let mut status = STATUS.lock().unwrap_or_else(PoisonError::into_inner);
    // A failure stays recorded: the folder it names is still unlabelled.
    if !matches!(&*status, Some(Err(_))) {
        *status = Some(outcome);
    }
}

fn label_folder(folder: &Path, closing: &appcontainer::Closing) -> Result<Labelled, String> {
    std::fs::create_dir_all(folder).map_err(|err| format!("{}: {err}", folder.display()))?;
    let folder = &resolved(folder).map_err(|err| format!("{}: {err}", folder.display()))?;
    let current = label_of(folder).map_err(|err| format!("{}: {err}", folder.display()))?;
    let access = access_of(folder).map_err(|err| format!("{}: {err}", folder.display()))?;
    if carries(&current, true) && closing.is_finished(&access) {
        return Ok(Labelled::Already);
    }
    // The access list first: that drops the entry of an earlier finished call. A folder that still
    // had it when its label came back would look finished before it is checked.
    let close = appcontainer::close_to_containers(folder, &access, closing);
    if closing.has_finished_entry(&access) {
        close.clone()?;
    }
    let set = set_label(folder, NO_READ_UP_LABEL)
        .map_err(|err| format!("cannot label {}: {err}", folder.display()));
    // Whatever the calls said, find the first path that is not covered: that is the one to name.
    verify(folder, closing)?;
    set?;
    close?;
    let access = access_of(folder).map_err(|err| format!("{}: {err}", folder.display()))?;
    appcontainer::finish_closing(folder, &access, closing)?;
    Ok(Labelled::Set)
}

/// The folder itself: where a link leads when `folder` is one (a data folder moved to another
/// drive, say). [`verify`] does not follow links, so it would check nothing behind it.
fn resolved(folder: &Path) -> io::Result<PathBuf> {
    if std::fs::symlink_metadata(folder)?.file_type().is_symlink() {
        std::fs::canonicalize(folder)
    } else {
        Ok(folder.to_path_buf())
    }
}

/// Checks every file and folder under `root` (links in it are not followed) carries the label and
/// is closed to the worker's container.
fn verify(root: &Path, closing: &appcontainer::Closing) -> Result<(), String> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        let label = label_of(&path)
            .map_err(|err| format!("cannot read the label of {}: {err}", path.display()))?;
        if !carries(&label, path == root) {
            return Err(format!(
                "{} does not take the daemon's NO_READ_UP label ({label}); code mode needs \
                 every file in the daemon's folders to be labelled, so it is unavailable until \
                 that file can be relabelled or is removed",
                path.display()
            ));
        }
        let access = access_of(&path)
            .map_err(|err| format!("cannot read the access list of {}: {err}", path.display()))?;
        if closing.opens(&access) || (path == root && !appcontainer::is_protected(&access)) {
            return Err(format!(
                "{} lets the worker's AppContainer in ({access}); code mode needs every file in \
                 the daemon's folders closed to it, so it is unavailable until that entry is \
                 removed or the file is",
                path.display()
            ));
        }
        let meta =
            std::fs::symlink_metadata(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        if meta.is_dir() && !meta.file_type().is_symlink() {
            let entries = std::fs::read_dir(&path)
                .map_err(|err| format!("cannot list {}: {err}", path.display()))?;
            for entry in entries {
                let entry =
                    entry.map_err(|err| format!("cannot list {}: {err}", path.display()))?;
                if !entry.file_type().is_ok_and(|kind| kind.is_symlink()) {
                    pending.push(entry.path());
                }
            }
        }
    }
    Ok(())
}

/// Whether the SDDL label part `sddl` holds a mandatory label of at least Medium, effective on the
/// object itself, that forbids reading up; `container` also requires it to be inheritable by files
/// and folders.
pub fn carries(sddl: &str, container: bool) -> bool {
    let Some(sacl) = sddl.split("S:").nth(1) else {
        return false;
    };
    sacl.split('(').skip(1).any(|ace| {
        let fields: Vec<&str> = ace.trim_end_matches(')').split(';').collect();
        let [kind, flags, rights, _, _, sid, ..] = fields.as_slice() else {
            return false;
        };
        // Two letters a flag: `IOID` holds no `OI`.
        let has = |flag: &str| {
            flags
                .as_bytes()
                .chunks(2)
                .any(|code| code == flag.as_bytes())
        };
        *kind == "ML"
            && !has("IO")
            && rights.contains("NR")
            && matches!(
                *sid,
                "ME" | "HI" | "SI" | "S-1-16-8192" | "S-1-16-12288" | "S-1-16-16384"
            )
            && (!container || (has("OI") && has("CI")))
    })
}

/// The label part of `path`'s security descriptor, as SDDL (`S:(ML;...)`, or empty without one).
pub fn label_of(path: &Path) -> io::Result<String> {
    sddl_of(path, LABEL_SECURITY_INFORMATION)
}

/// The access list part of `path`'s security descriptor, as SDDL (`D:...`).
pub fn access_of(path: &Path) -> io::Result<String> {
    sddl_of(path, DACL_SECURITY_INFORMATION)
}

/// The `part` of `path`'s security descriptor, as SDDL.
fn sddl_of(path: &Path, part: OBJECT_SECURITY_INFORMATION) -> io::Result<String> {
    let name = wide(path);
    let mut descriptor: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `name` is NUL-terminated; only the descriptor is asked for, into a valid
    // out-pointer; the other out-pointers are optional.
    let status = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            part,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let mut text: *mut u16 = ptr::null_mut();
    let mut len = 0_u32;
    // SAFETY: `descriptor` came from the call above; `text` and `len` are valid out-pointers.
    let converted = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            part,
            &raw mut text,
            &raw mut len,
        )
    };
    let error = io::Error::last_os_error();
    // SAFETY: allocated by GetNamedSecurityInfoW with LocalAlloc, freed once.
    unsafe { LocalFree(descriptor) };
    if converted == 0 {
        return Err(error);
    }
    // SAFETY: `text` holds `len` UTF-16 units (with its NUL) from LocalAlloc, read then freed.
    let sddl = unsafe {
        let units = std::slice::from_raw_parts(text, len as usize);
        let sddl = String::from_utf16_lossy(units)
            .trim_end_matches('\0')
            .to_owned();
        LocalFree(text.cast());
        sddl
    };
    Ok(sddl)
}

/// Sets the mandatory label of `path` to the label in `sddl` (`S:(ML;...)`). On a folder,
/// Windows propagates an inheritable label to what it holds.
pub fn set_label(path: &Path, sddl: &str) -> io::Result<()> {
    let descriptor = Descriptor::from_sddl(sddl)?;
    let mut present = 0;
    let mut defaulted = 0;
    let mut sacl: *mut ACL = ptr::null_mut();
    // SAFETY: the descriptor is valid; all out-pointers are valid.
    if unsafe {
        GetSecurityDescriptorSacl(
            descriptor.as_ptr(),
            &raw mut present,
            &raw mut sacl,
            &raw mut defaulted,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let name = wide(path);
    // SAFETY: `name` is NUL-terminated; `sacl` points into `descriptor`, alive for the call;
    // only the label is set.
    let status = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null(),
            sacl,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Labelled, appcontainer, carries, label_folder, label_of};

    #[test]
    fn the_label_is_recognised_in_its_sddl_forms() {
        assert!(carries("S:(ML;OICI;NWNR;;;ME)", true));
        assert!(carries("S:(ML;OICIID;NWNR;;;ME)", true));
        assert!(carries("S:(ML;ID;NWNR;;;ME)", false));
        assert!(carries("S:AI(ML;OICIID;NRNW;;;S-1-16-8192)", true));
        // Not inheritable, not read-up, too low, or no label at all.
        assert!(!carries("S:(ML;;NWNR;;;ME)", true));
        assert!(!carries("S:(ML;OICI;NW;;;ME)", true));
        assert!(!carries("S:(ML;OICI;NWNR;;;LW)", true));
        assert!(!carries("", false));
        // Only for what the folder will hold, not for the object itself.
        assert!(!carries("S:(ML;OICIIO;NWNR;;;ME)", true));
        assert!(!carries("S:(ML;OICIIO;NWNR;;;ME)", false));
        // Inherited by folders only: `IOID` spells no `OI`.
        assert!(!carries("S:(ML;CIIOID;NWNR;;;ME)", true));
        assert!(!carries("S:(ML;CI;NWNR;;;ME)", true));
    }

    /// A restarted daemon knows nothing of the failure, and the folder itself is labelled and
    /// closed by then: it must be checked again, not taken for done.
    #[test]
    fn a_folder_that_failed_its_check_fails_again_after_a_restart() {
        let closing = appcontainer::Closing::current().unwrap();
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let open = data.join("open.json");
        std::fs::write(&open, "secret").unwrap();
        // An entry of the file's own, which closing the folder does not take away.
        appcontainer::grant_read_execute(&open, false).unwrap();

        for start in 1..=2 {
            let reason = label_folder(&data, &closing).unwrap_err();
            assert!(reason.contains("open.json"), "start {start}: {reason}");
        }
        std::fs::remove_file(&open).unwrap();
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Set));
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Already));
    }

    /// A folder closed but never checked (an earlier release's, or a daemon that ended halfway)
    /// is checked; so is a finished one that was opened again.
    #[test]
    fn a_folder_without_the_finished_entry_is_checked_again() {
        let closing = appcontainer::Closing::current().unwrap();
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Set));
        let finished = super::access_of(&data).unwrap();
        assert!(closing.is_finished(&finished), "{finished}");

        appcontainer::close_to_containers(&data, &finished, &closing).unwrap();
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Set));

        appcontainer::grant_read_execute(&data, true).unwrap();
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Set));
        assert_eq!(label_folder(&data, &closing), Ok(Labelled::Already));
    }

    /// The daemon's folder may be a junction (moved to another drive): what is behind it is
    /// labelled and checked, not only the link.
    #[test]
    fn a_folder_that_is_a_junction_is_checked_behind_it() {
        let closing = appcontainer::Closing::current().unwrap();
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let held = target.join("held.json");
        std::fs::write(&held, "secret").unwrap();
        appcontainer::grant_read_execute(&held, false).unwrap();
        let link = root.path().join("link");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");

        let reason = label_folder(&link, &closing).unwrap_err();
        assert!(reason.contains("held.json"), "{reason}");
        std::fs::remove_file(&held).unwrap();
        std::fs::write(&held, "secret").unwrap();
        assert_eq!(label_folder(&link, &closing), Ok(Labelled::Set));
        assert!(carries(&label_of(&held).unwrap(), false));
    }
}

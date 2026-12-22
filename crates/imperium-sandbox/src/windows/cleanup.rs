//! What a run leaves behind on Windows: its AppContainer profile, and folders its commands closed to
//! the user.

use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
};

use imperium_script::windows::{appcontainer, current_user_sid, labels};

use super::{is_run_id, listed_as, scoped_name, user_only};

/// The marker of a run with an AppContainer profile of its own: `<run id>.profile`, beside the run
/// folder, where no command may write. It names the profile even when the folder is gone.
const PROFILE_EXTENSION: &str = "profile";

pub(super) fn profile_marker(folder: &Path) -> PathBuf {
    folder.with_extension(PROFILE_EXTENSION)
}

/// Deletes the AppContainer profile of the run whose folder is `folder`, if it had one of its own,
/// and then its marker, so that the next sweep retries what failed.
pub(crate) fn forget_profile(folder: &Path) -> io::Result<()> {
    let marker = profile_marker(folder);
    match fs::symlink_metadata(&marker) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    let Some(id) = folder
        .file_name()
        .and_then(OsStr::to_str)
        .filter(|id| is_run_id(id))
    else {
        return Ok(());
    };
    appcontainer::delete_profile(&scoped_name(id))?;
    match fs::remove_file(&marker) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// When `file` is the marker of a run whose folder is gone (its last command may have removed it as
/// the run was killed), deletes that run's profile. A run makes its folder before the marker, so one
/// still being made is never taken for it.
pub(crate) fn forget_orphan(file: &Path) -> io::Result<()> {
    if file.extension() != Some(OsStr::new(PROFILE_EXTENSION)) {
        return Ok(());
    }
    let folder = file.with_extension("");
    match fs::symlink_metadata(&folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => forget_profile(&folder),
        Err(error) => Err(error),
        Ok(_) => Ok(()),
    }
}

/// Gives the user full control of every folder under `folder` (and of `folder`) whose access list
/// withholds it, so that a command that closed a folder in its copy cannot keep the run folder from
/// being removed. No link is entered, and nothing a link leads to is changed. Files need nothing: whoever may change a folder may
/// delete what is in it.
///
/// The user owns these folders, which is what allows the change. A list that names `OWNER RIGHTS`
/// takes that away too: such a folder is left as it is, and only an administrator can remove it.
pub(crate) fn open_up(folder: &Path) {
    let Ok(user) = current_user_sid() else {
        return;
    };
    let open = user_only(&user);
    let mut pending = vec![verbatim(folder)];
    while let Some(folder) = pending.pop() {
        if !labels::access_of(&folder).is_ok_and(|access| is_open_to(&access, &user)) {
            let _ = appcontainer::set_protected_alone(&folder, &open);
        }
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        pending.extend(
            entries
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path()),
        );
    }
}

/// `folder` in the `\\?\` form, which reaches the long paths and odd names a command may make. Only
/// the folder it is in is resolved, never `folder` itself.
fn verbatim(folder: &Path) -> PathBuf {
    folder
        .parent()
        .zip(folder.file_name())
        .and_then(|(parent, name)| Some(fs::canonicalize(parent).ok()?.join(name)))
        .unwrap_or_else(|| folder.to_path_buf())
}

/// Whether the access list `access` gives `user` full control of the object itself and holds nothing
/// but allow entries.
fn is_open_to(access: &str, user: &str) -> bool {
    let user = listed_as(user);
    let mut full = false;
    for entry in access.split('(').skip(1) {
        let fields: Vec<&str> = entry.trim_end_matches(')').split(';').collect();
        let ["A", flags, rights, _, _, sid] = fields.as_slice() else {
            return false;
        };
        let inherit_only = flags.as_bytes().chunks(2).any(|flag| flag == b"IO");
        full |= *rights == "FA" && !inherit_only && sid.eq_ignore_ascii_case(user);
    }
    full
}

#[cfg(test)]
mod tests {
    use super::is_open_to;

    #[test]
    fn a_folder_is_open_only_with_full_control_and_no_other_kind_of_entry() {
        let user = "S-1-5-21-1-2-3-1001";
        let open = |access: &str| is_open_to(access, user);
        assert!(open(
            "D:AI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;S-1-5-21-1-2-3-1001)"
        ));
        assert!(!open("D:P(A;OICI;FA;;;SY)"));
        assert!(!open("D:P(A;OICIIO;FA;;;S-1-5-21-1-2-3-1001)"));
        assert!(!open("D:P(A;OICI;0x1200a9;;;S-1-5-21-1-2-3-1001)"));
        assert!(!open("D:P(D;;SD;;;WD)(A;OICI;FA;;;S-1-5-21-1-2-3-1001)"));
        assert!(!open("D:P"));
        assert!(!open("D:NO_ACCESS_CONTROL"));
        // The built-in administrator is written by its alias.
        assert!(is_open_to("D:P(A;OICI;FA;;;LA)", "S-1-5-21-1-2-3-500"));
    }
}

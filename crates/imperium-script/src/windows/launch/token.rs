//! The restricted, low-integrity token the worker runs under, and the access list that keeps the
//! workers apart.

use super::super::Descriptor;
use super::super::current_user_sid;
use super::super::token_information;
use super::super::wide;
use super::Handle;
use std::io;
use std::mem::size_of;
use std::ptr;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::ACL;
use windows_sys::Win32::Security::AdjustTokenPrivileges;
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows_sys::Win32::Security::CreateRestrictedToken;
use windows_sys::Win32::Security::CreateWellKnownSid;
use windows_sys::Win32::Security::DISABLE_MAX_PRIVILEGE;
use windows_sys::Win32::Security::GetLengthSid;
use windows_sys::Win32::Security::GetSecurityDescriptorDacl;
use windows_sys::Win32::Security::LUID_AND_ATTRIBUTES;
use windows_sys::Win32::Security::PSID;
use windows_sys::Win32::Security::SE_PRIVILEGE_REMOVED;
use windows_sys::Win32::Security::SID_AND_ATTRIBUTES;
use windows_sys::Win32::Security::SetTokenInformation;
use windows_sys::Win32::Security::TOKEN_ADJUST_DEFAULT;
use windows_sys::Win32::Security::TOKEN_ALL_ACCESS;
use windows_sys::Win32::Security::TOKEN_DEFAULT_DACL;
use windows_sys::Win32::Security::TOKEN_MANDATORY_LABEL;
use windows_sys::Win32::Security::TOKEN_PRIVILEGES;
use windows_sys::Win32::Security::TokenDefaultDacl;
use windows_sys::Win32::Security::TokenIntegrityLevel;
use windows_sys::Win32::Security::TokenPrivileges;
use windows_sys::Win32::Security::WinBuiltinAdministratorsSid;
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::System::Threading::OpenProcessToken;

/// Low integrity: `SECURITY_MANDATORY_LOW_RID`.
pub(super) const LOW_INTEGRITY_SID: &str = "S-1-16-4096";

/// `SE_GROUP_INTEGRITY`: the token group that carries the integrity level.
pub(super) const SE_GROUP_INTEGRITY: u32 = 0x20;

/// `SECURITY_MAX_SID_SIZE`.
pub(super) const MAX_SID_BYTES: usize = 68;

/// The locally unique id of `SeChangeNotifyPrivilege` (`SE_CHANGE_NOTIFY_PRIVILEGE`), the one
/// privilege the worker keeps.
pub(super) const CHANGE_NOTIFY_LUID: u32 = 23;

/// The restricted, privilege-free, Low-integrity token (step 1).
pub(super) fn low_token() -> io::Result<Handle> {
    let mut own: HANDLE = ptr::null_mut();
    // SAFETY: the pseudo-handle of this process; `own` is a valid out-pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &raw mut own) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let own = Handle(own);

    let mut admins = [0_u8; MAX_SID_BYTES];
    let mut admins_len = MAX_SID_BYTES as u32;
    // SAFETY: `admins` is a buffer of `admins_len` bytes, the largest a SID can be.
    if unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            ptr::null_mut(),
            admins.as_mut_ptr().cast(),
            &raw mut admins_len,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let disable = [SID_AND_ATTRIBUTES {
        Sid: admins.as_mut_ptr().cast(),
        Attributes: 0,
    }];
    let mut restricted: HANDLE = ptr::null_mut();
    // SAFETY: `own` is open; `disable` holds one valid SID that outlives the call; no
    // privileges or restricting SIDs are passed; `restricted` is a valid out-pointer.
    if unsafe {
        CreateRestrictedToken(
            own.0,
            DISABLE_MAX_PRIVILEGE,
            1,
            disable.as_ptr(),
            0,
            ptr::null(),
            0,
            ptr::null(),
            &raw mut restricted,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let restricted = Handle(restricted);
    remove_all_privileges(&restricted)?;
    set_low_integrity(&restricted)?;
    Ok(restricted)
}

/// The access list of the worker's process and threads (step 7): the daemon's user and the system,
/// and no AppContainer. Without it Windows uses the token's default list, which grants an
/// AppContainer process's own package SID. Every session's worker has that one SID, so a program
/// that escaped the interpreter could open another session's worker, take its pipe or write its
/// memory, and call tools as that session. An AppContainer is checked against the list a second
/// time, as its own SID and `ALL APPLICATION PACKAGES`, so the user's entry does not let it in.
///
/// The workers also share an owner, the daemon's user.
/// Windows lets an object's owner read and change its access list whatever the list says, unless
/// the list has an entry for `OWNER RIGHTS` (`OW`, S-1-3-4). A process in an AppContainer was
/// refused that in a test, but Microsoft does not document it, so the entry here leaves an owner
/// only the reading. The daemon keeps every right through the user's own entry.
pub(super) fn owner_only() -> io::Result<Descriptor> {
    Descriptor::from_sddl(&format!(
        "D:P(A;;RC;;;OW)(A;;GA;;;{})(A;;GA;;;SY)",
        current_user_sid()?
    ))
}

/// Makes the access list of `access` the default of `process`'s token (step 7). Windows gives it
/// to what the process creates without a descriptor of its own, its later threads above all. The
/// process is still suspended, so it has created nothing yet. It is set on the child's own token
/// and not on the one passed to `CreateProcessAsUserW`: Windows derives the AppContainer token
/// from that one and adds the package SID to its default list.
pub(super) fn restrict_default_dacl(process: HANDLE, access: &Descriptor) -> io::Result<()> {
    let mut present = 0;
    let mut defaulted = 0;
    let mut acl: *mut ACL = ptr::null_mut();
    // SAFETY: `access` is a live descriptor; the three out-pointers are valid. The list points
    // into the descriptor, which outlives its use here.
    if unsafe {
        GetSecurityDescriptorDacl(
            access.as_ptr(),
            &raw mut present,
            &raw mut acl,
            &raw mut defaulted,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // A missing list would mean no access control at all.
    if present == 0 || acl.is_null() {
        return Err(io::Error::other("the descriptor has no access list"));
    }
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: `process` is the child, opened with every access by its creation; `token` is a
    // valid out-pointer.
    if unsafe { OpenProcessToken(process, TOKEN_ADJUST_DEFAULT, &raw mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = Handle(token);
    let default = TOKEN_DEFAULT_DACL { DefaultDacl: acl };
    // SAFETY: `token` is open with TOKEN_ADJUST_DEFAULT; `default` is the structure the class
    // names, with its size, and the list it points to lives through the call, which copies it.
    if unsafe {
        SetTokenInformation(
            token.0,
            TokenDefaultDacl,
            (&raw const default).cast(),
            size_of::<TOKEN_DEFAULT_DACL>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Removes every privilege `DISABLE_MAX_PRIVILEGE` left but `SeChangeNotifyPrivilege` (step 1).
pub(super) fn remove_all_privileges(token: &Handle) -> io::Result<()> {
    let buffer = token_information(token.0, TokenPrivileges)?;
    // SAFETY: the buffer holds a TOKEN_PRIVILEGES: a count, then that many entries.
    let entries: Vec<LUID_AND_ATTRIBUTES> = unsafe {
        let privileges = buffer.as_ptr().cast::<TOKEN_PRIVILEGES>();
        let count = (*privileges).PrivilegeCount as usize;
        std::slice::from_raw_parts((&raw const (*privileges).Privileges).cast(), count).to_vec()
    };
    let entries: Vec<LUID_AND_ATTRIBUTES> = entries
        .into_iter()
        .filter(|entry| !(entry.Luid.LowPart == CHANGE_NOTIFY_LUID && entry.Luid.HighPart == 0))
        .collect();
    if entries.is_empty() {
        return Ok(());
    }
    // A TOKEN_PRIVILEGES with `entries.len()` entries, built in an aligned buffer.
    let bytes = size_of::<TOKEN_PRIVILEGES>() + entries.len() * size_of::<LUID_AND_ATTRIBUTES>();
    let mut new_state = vec![0_u64; bytes.div_ceil(8)];
    // SAFETY: `new_state` is large enough for the count and every entry, and aligned.
    unsafe {
        let privileges = new_state.as_mut_ptr().cast::<TOKEN_PRIVILEGES>();
        (*privileges).PrivilegeCount = entries.len() as u32;
        let first = (&raw mut (*privileges).Privileges).cast::<LUID_AND_ATTRIBUTES>();
        for (index, entry) in entries.iter().enumerate() {
            first.add(index).write(LUID_AND_ATTRIBUTES {
                Luid: entry.Luid,
                Attributes: SE_PRIVILEGE_REMOVED,
            });
        }
    }
    // SAFETY: `token` is open with TOKEN_ALL_ACCESS; `new_state` is a valid TOKEN_PRIVILEGES;
    // no previous state is asked for.
    let adjusted = unsafe {
        AdjustTokenPrivileges(
            token.0,
            0,
            new_state.as_ptr().cast(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    // AdjustTokenPrivileges succeeds even when it changed only some; the last error says so.
    // SAFETY: reads this thread's last error.
    let last = unsafe { GetLastError() };
    if adjusted == 0 || last != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(last as i32));
    }
    Ok(())
}

pub(super) fn set_low_integrity(token: &Handle) -> io::Result<()> {
    let text = wide(LOW_INTEGRITY_SID);
    let mut sid: PSID = ptr::null_mut();
    // SAFETY: `text` is NUL-terminated; `sid` is a valid out-pointer.
    if unsafe { ConvertStringSidToSidW(text.as_ptr(), &raw mut sid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: sid,
            Attributes: SE_GROUP_INTEGRITY,
        },
    };
    // SAFETY: `sid` is a valid SID from the conversion.
    let size = size_of::<TOKEN_MANDATORY_LABEL>() as u32 + unsafe { GetLengthSid(sid) };
    // SAFETY: `token` is open with TOKEN_ALL_ACCESS; `label` and the SID it points to live
    // through the call.
    let set = unsafe {
        SetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            (&raw const label).cast(),
            size,
        )
    };
    let error = io::Error::last_os_error();
    // SAFETY: the SID came from LocalAlloc in the conversion and is freed once.
    unsafe { LocalFree(sid) };
    if set == 0 {
        return Err(error);
    }
    Ok(())
}

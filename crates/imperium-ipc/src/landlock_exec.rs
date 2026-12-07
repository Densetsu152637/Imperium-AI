//! Applying a Landlock ruleset to a child between `fork` and `exec`.
//!
//! The ruleset is built in the parent (`imperium-tools`), where allocating and opening files are
//! safe. The hook then makes the two calls that confine the child (`prctl(PR_SET_NO_NEW_PRIVS)`
//! and `landlock_restrict_self`), which take only the ruleset's descriptor. This module allows
//! `unsafe` because the hook runs between `fork` and `exec` (`CommandExt::pre_exec`).
#![allow(unsafe_code)]

use std::io;
use std::os::unix::process::CommandExt;
use std::sync::{Mutex, PoisonError};

use landlock::{RulesetCreated, RulesetStatus};

/// The error number the spawn fails with when the child could not apply its ruleset. Nothing
/// after `fork` may allocate, so the hook reports no message: the parent maps this number to
/// one (`ENOTRECOVERABLE`, which nothing else the spawn reports uses).
pub const LANDLOCK_NOT_ENFORCED: i32 = libc::ENOTRECOVERABLE;

/// Makes `command`'s child restrict itself with `ruleset` just before it runs its program. The
/// spawn fails with [`LANDLOCK_NOT_ENFORCED`], and the program never runs, when the restriction
/// is not fully applied: a kernel that does not enforce the ruleset, or `no_new_privs` that could
/// not be set.
pub fn confine_before_exec(command: &mut std::process::Command, ruleset: RulesetCreated) {
    let slot = Mutex::new(Some(ruleset));
    // SAFETY: the hook runs in the child between `fork` and `exec`. It takes the ruleset out of
    // a mutex only this hook uses (its copy of the memory is the child's own, so no other thread
    // can hold it), then calls `restrict_self`, which makes two system calls on the ruleset's
    // descriptor and the integers it holds. The ruleset was built before the fork, so nothing is
    // opened or created here, and every failure is reported as a bare error number, which
    // allocates nothing.
    unsafe {
        command.pre_exec(move || {
            let not_enforced = || io::Error::from_raw_os_error(LANDLOCK_NOT_ENFORCED);
            let ruleset = slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
                .ok_or_else(not_enforced)?;
            match ruleset.restrict_self() {
                Ok(status)
                    if status.ruleset != RulesetStatus::NotEnforced && status.no_new_privs =>
                {
                    Ok(())
                }
                _ => Err(not_enforced()),
            }
        });
    }
}

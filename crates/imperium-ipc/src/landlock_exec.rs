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

/// Makes `command`'s child restrict itself with `ruleset` just before it runs its program. The
/// spawn fails, and the program never runs, when the restriction is not fully applied: a kernel
/// that does not enforce the ruleset, or `no_new_privs` that could not be set.
pub fn confine_before_exec(command: &mut std::process::Command, ruleset: RulesetCreated) {
    let slot = Mutex::new(Some(ruleset));
    // SAFETY: the hook runs in the child between `fork` and `exec`. It takes the ruleset out of
    // a mutex only this hook uses (its copy of the memory is the child's own, so no other thread
    // can hold it), then calls `restrict_self`, which makes two system calls on the ruleset's
    // descriptor and the integers it holds. The ruleset was built before the fork, so nothing is
    // opened or created here, and no allocation happens unless the restriction fails and an
    // error is reported.
    unsafe {
        command.pre_exec(move || {
            let ruleset = slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
                .ok_or_else(|| io::Error::other("the Landlock ruleset was already applied"))?;
            match ruleset.restrict_self() {
                Ok(status)
                    if status.ruleset != RulesetStatus::NotEnforced && status.no_new_privs =>
                {
                    Ok(())
                }
                Ok(_) => Err(io::Error::other(
                    "Landlock did not enforce the ruleset on this kernel",
                )),
                Err(error) => Err(io::Error::other(error)),
            }
        });
    }
}

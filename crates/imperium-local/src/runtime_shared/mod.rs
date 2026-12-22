//! The machine-wide llama.cpp install: one copy of each build under the machine-wide folder
//! ([`imperium_config::Paths::machine_dir`], such as `C:\Program Files\Imperium`), laid out as
//! in the user's data folder (`runtimes/llama.cpp/<build>/imperium-runtime-llama.cpp-<pack>/`,
//! with `active.json` naming the build in use), so every user of the machine and other tools that
//! take a `llama-server` path can run the same binaries.
//!
//! Only administrators write there. An install ([`install_for_machine`]) downloads, verifies
//! and smoke-tests the build as the user, in a staging folder under the user's data folder,
//! keeping the verified release archives, then puts it machine-wide with [`promote`]: directly
//! when this process may write there, otherwise through one elevated run of the daemon's own
//! executable (`imperium-core runtime-promote`, a UAC prompt on Windows, `pkexec` on Linux), and
//! only when that executable is itself in an administrators-only folder ([`program_admin_only`]).
//!
//! The elevated run trusts nothing the user's process made. Its command line names only the
//! release, the build, the machine-wide folder (which must be the one it works out itself) and
//! the folder holding the downloaded archives. It reads the release's asset digests from GitHub
//! itself, over TLS ([`helper_client`]: no proxy, only the certificate authorities built into
//! the program, only GitHub's API host, so no setting the user can change decides what it
//! trusts), refuses a release older than the machine-wide build in use unless its command line
//! says `--rollback`, copies each archive into an administrators-only staging folder while
//! hashing it, refuses any whose digest differs from the release's, and unpacks the build there
//! from those copies itself. The finished build is renamed into place (a build of the same
//! release already there is moved aside first and restored on failure), then `active.json` is
//! switched (written to a temporary file and renamed, so readers see the old or the new build).
//! When the prompt is declined, Imperium itself is installed for this user only, the user has no
//! administrator rights, or the OS has no elevated install (macOS for now), the build stays the
//! user's own, in the data folder, and the install says why.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use imperium_api::encoding::hex;
use sha2::{Digest, Sha256};

use crate::runtime::{
    GITHUB_API, InstallError, Installed, Place, Progress, Release, Roots, Selection, Verify,
    activate, assemble, expected_sha256, fetch_release, install_first_working,
    install_first_working_at, kept_archives, pack_dir_in, read_active, releases_root,
    safe_file_name, select, server_in, valid_ref,
};

mod admin;
mod digest;
mod elevate;
mod helper;
mod install;
mod place;
mod promotion;
#[cfg(test)]
mod tests;

pub use self::admin::*;
pub use self::digest::*;
pub use self::elevate::*;
pub use self::helper::*;
pub use self::install::*;
pub use self::place::*;
pub use self::promotion::*;

/// The argument that makes the daemon's executable run [`run_helper`] instead of the daemon.
pub const HELPER_ARG: &str = "runtime-promote";
/// The folder under `<data>/runtimes` a build is staged in before it is put machine-wide.
pub(super) const STAGING: &str = "machine-staging";

/// Why putting a build machine-wide failed. Each kind is also the elevated run's exit code
/// ([`PromoteError::exit_code`]), the only thing it reports: it writes nothing into the user's
/// folders.
#[derive(Debug, thiserror::Error)]
pub enum PromoteError {
    #[error("the install request is not valid: {0}")]
    Request(String),
    #[error("{0} does not match llama.cpp's release")]
    Mismatch(String),
    #[error("{0}: {1}")]
    Io(String, std::io::Error),
    #[error(
        "llama.cpp's release could not be read from api.github.com (contacted directly, \
         ignoring proxies): {0}"
    )]
    Release(String),
    #[error("the machine-wide folder is not administrators-only: {0}")]
    Untrusted(String),
}

impl PromoteError {
    /// Whether an elevated run may succeed where this process failed: it could not write the
    /// machine-wide folder (access denied, typically). A refused request or a changed file
    /// fails the same way elevated.
    pub fn needs_elevation(&self) -> bool {
        matches!(self, PromoteError::Io(..))
    }

    /// The elevated run's exit code for this error.
    pub fn exit_code(&self) -> i32 {
        match self {
            PromoteError::Request(_) => 3,
            PromoteError::Mismatch(_) => 4,
            PromoteError::Io(..) => 5,
            PromoteError::Release(_) => 6,
            PromoteError::Untrusted(_) => 7,
        }
    }

    /// What an exit code of the elevated run means.
    pub fn describe_exit(code: i64) -> String {
        match code {
            3 => "the elevated install refused the request".into(),
            4 => "a downloaded file does not match llama.cpp's release, so nothing was installed \
                  machine-wide"
                .into(),
            5 => "the elevated install could not write the machine-wide folder".into(),
            6 => "the elevated install could not read llama.cpp's release from GitHub (it \
                  contacts api.github.com directly and ignores proxies, so behind a proxy or \
                  offline nothing can be installed machine-wide). GitHub also refuses requests \
                  once its limit for this network address is used up: then try again in an \
                  hour, or from another network"
                .into(),
            7 => "the machine-wide folder can be changed by accounts other than administrators"
                .into(),
            code => format!("the elevated install failed (exit code {code})"),
        }
    }
}

pub(super) fn io(context: impl Into<String>) -> impl FnOnce(std::io::Error) -> PromoteError {
    let context = context.into();
    move |error| PromoteError::Io(context, error)
}

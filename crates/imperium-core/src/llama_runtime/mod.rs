//! Getting and keeping a llama.cpp runtime, always with the user's yes. Nothing is downloaded
//! on its own: when local models are on and no usable runtime is there (or only a CPU build on a
//! machine with a GPU, or Imperium's build for an earlier release than it now pins), `decide`
//! says an install should be offered, and `runtime.status` lists the offer with its size and
//! source ([`crate::onboarding`]); the user approves it with `runtime.install` (the Local models
//! panel, or `imperium runtime install`). `runtime.update` installs llama.cpp's latest release
//! beside the build in use and switches to it once it works ([`update`]), or, for a
//! `llama-server` the user keeps outside Imperium's folders, in a sibling folder, pointing
//! `runtime.llamacpp.custom_path` at it ([`Route::Beside`]); `runtime.check_update` looks for
//! one at most once a day ([`check_update`]). A `llama-server` a package manager installed is
//! upgraded with that package manager when `runtime.llamacpp.update_external` says so. Nothing
//! happens while local models are off, and nothing at all when the app starts: the launcher
//! only asks the daemon before each llama.cpp model loads ([`Hooks`]).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, Weak};
use std::time::Duration;

use imperium_local::backend::missing_runtime;
use imperium_local::hardware::Hardware;
use imperium_local::process::RuntimeHooks;
use imperium_local::runtime::{
    AutoInstall, GITHUB_API, Place, Resolved, SOURCE_CUSTOM, SOURCE_DETECTED, SOURCE_PACK,
    auto_install, build_number, fetch_approved, fetch_exact, fetch_latest,
    install_first_working_at, installed_ref, llama_cpp_ref, pinned_build, ref_build, releases_root,
    remove_earlier_releases, resolve, smoke_test, valid_ref,
};
use imperium_local::runtime_check::{self, home_dir};
use imperium_local::runtime_release::{
    Checked, beside_container, due, newer, now_s, plan, read_cache, update_packs, write_cache,
};
use imperium_local::runtime_shared::{
    ELEVATE_WITH_HELPER, install_for_machine, machine_wide_offer,
};
use imperium_local::runtime_update::{
    ExternalUpdate, InstallKind, external_update, install_kind, upgrade_command,
};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    RUNTIME_UPDATE_PROGRESS, RuntimeInstallJob, RuntimeUpdateCheck, RuntimeUpdateJob,
    RuntimeUpdateOffer,
};

use crate::DaemonState;

mod install;
#[cfg(test)]
mod tests;
mod update;

pub(crate) use self::install::*;
pub(crate) use self::update::*;

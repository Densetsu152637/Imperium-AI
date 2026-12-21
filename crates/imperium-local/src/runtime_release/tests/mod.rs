use std::future::Future;
use std::io::Write;
use std::pin::Pin;

use axum::Router;
use axum::routing::get;
use imperium_api::encoding::hex;
use sha2::{Digest, Sha256};

use super::*;
use crate::runtime::Roots;
use crate::runtime::{
    Place, Verdict, activate, build_number, fetch_approved, fetch_exact, fetch_latest,
    fetch_release, install_first_working, install_first_working_at, installed_refs, pack_dir_in,
    read_active, server_path, use_build,
};
use crate::runtime_shared::{Elevation, Placed, PromoteError, Promotion, install_for_machine};

mod machine;
mod semver;
mod update;

#[allow(unused_imports)]
use self::{machine::*, semver::*, update::*};

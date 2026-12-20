use std::sync::Mutex;

use super::*;
use crate::hardware::Gpu;
use axum::Router;
use axum::routing::get as get_route;

pub(super) const REF: &str = "b12180";

/// The asset names of llama.cpp b12180 that matter here.
pub(super) const NAMES: &[&str] = &[
    "cudart-llama-b12180-bin-ubuntu-cuda-12.8-x64.tar.gz",
    "cudart-llama-b12180-bin-ubuntu-cuda-13.5-x64.tar.gz",
    "cudart-llama-bin-win-cuda-12.4-x64.zip",
    "cudart-llama-bin-win-cuda-13.5-arm64.zip",
    "cudart-llama-bin-win-cuda-13.5-x64.zip",
    "llama-b12180-bin-android-arm64.tar.gz",
    "llama-b12180-bin-linux-arm64-snapdragon.tar.gz",
    "llama-b12180-bin-macos-arm64.tar.gz",
    "llama-b12180-bin-macos-x64.tar.gz",
    "llama-b12180-bin-ubuntu-26.04-s390x.tar.gz",
    "llama-b12180-bin-ubuntu-arm64.tar.gz",
    "llama-b12180-bin-ubuntu-cuda-12.8-x64.tar.gz",
    "llama-b12180-bin-ubuntu-cuda-13.5-x64.tar.gz",
    "llama-b12180-bin-ubuntu-rocm-10.0-x64.tar.gz",
    "llama-b12180-bin-ubuntu-vulkan-x64.tar.gz",
    "llama-b12180-bin-ubuntu-x64.tar.gz",
    "llama-b12180-bin-win-cpu-arm64.zip",
    "llama-b12180-bin-win-cpu-x64.zip",
    "llama-b12180-bin-win-cuda-12.4-x64.zip",
    "llama-b12180-bin-win-cuda-13.5-arm64.zip",
    "llama-b12180-bin-win-cuda-13.5-x64.zip",
    "llama-b12180-bin-win-vulkan-x64.zip",
    "llama-b12180-ui.tar.gz",
    "llama-b12180-xcframework.zip",
];

mod extract;
mod install;
mod select;
mod tags;

#[allow(unused_imports)]
use self::{extract::*, install::*, select::*, tags::*};

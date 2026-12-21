#!/usr/bin/env bash
# Runs the relay wire protocol's cargo-fuzz target (crates/imperium-remote-proto/fuzz, target
# `decode`: every decoder on arbitrary input) for FUZZ_SECONDS, 600 by default, as the remote relay
# plan's stage R0 requires. Needs a nightly toolchain and cargo-fuzz (ci.yml's remote-proto-fuzz job
# installs both). A crash, panic, leak or round-trip mismatch fails the run; libFuzzer writes the
# input to fuzz/artifacts/decode/, which the job uploads.
set -euo pipefail

seconds="${FUZZ_SECONDS:-600}"
cd "$(dirname "$0")/../../crates/imperium-remote-proto"
# The fuzz crate is its own workspace with its own committed lockfile.
cargo +nightly fuzz build decode
cargo +nightly fuzz run decode -- -max_total_time="$seconds" -rss_limit_mb=2048

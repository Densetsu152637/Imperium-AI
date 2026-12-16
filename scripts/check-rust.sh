#!/usr/bin/env bash
# Rust checks, shared by local development and CI.
set -euo pipefail

# The whole check runs in a cap unit, so a runaway build or test is stopped instead of taking the
# machine down: half of RAM, at most 32 GiB (IMPERIUM_RUST_MEMORY_MB sets it in MiB, 0 turns it
# off). CI does not cap it unless it sets the variable: its runners are small, and a cap there
# is a failure of the build rather than of a runaway. Inside an agent's command unit the smaller
# cap of that unit binds, because a unit cannot exceed the one it runs in.
if [ -z "${IMPERIUM_LIMITED:-}" ]; then
  memory="${IMPERIUM_RUST_MEMORY_MB:-}"
  if [ -z "$memory" ] && [ -z "${CI:-}" ]; then
    memory="auto:50:32768"
  fi
  if [ -n "$memory" ] && [ "$memory" != 0 ]; then
    export IMPERIUM_LIMITED=1
    exec bash "$(dirname "$0")/limited.sh" "$memory" -- bash "$0" "$@"
  fi
fi

# IMPERIUM_RUST_PACKAGES (space-separated crate names, set by CI on a pull request) narrows clippy
# and the tests to the changed packages and their dependents; empty means the whole workspace.
# `lint` as the first argument runs only the formatting and clippy checks (CI's fast-fail job).
scope=(--workspace)
if [ -n "${IMPERIUM_RUST_PACKAGES:-}" ]; then
  scope=()
  for crate in $IMPERIUM_RUST_PACKAGES; do scope+=(-p "$crate"); done
fi

cargo fmt --all --check
if [ "${1:-}" = lint ]; then
  cargo clippy "${scope[@]}" --all-targets --locked -- -D warnings
  exit 0
fi

# The test-only `test-host` feature of imperium-github (any API host) must not reach a shipped build.
for package in imperium-core imperium-cli imperium-desktop; do
  # Captured first, so a failing `cargo tree` stops the script instead of reading as "not found".
  tree="$(cargo tree --locked -p "$package" --edges normal,features)"
  if grep -F 'imperium-github feature "test-host"' <<<"$tree"; then
    echo "$package enables imperium-github's test-host feature in a normal build." >&2
    exit 1
  fi
  # Nor may code mode's test hooks (forcing a confinement stage to fail), nor the confinement
  # probe's (imperium-tools' test-support, which pulls in the landlock crate).
  if grep -E 'imperium-(script(-worker)?|tools|ipc) feature "test-support"' <<<"$tree"; then
    echo "$package enables a test-support feature in a normal build." >&2
    exit 1
  fi
  # Nor the browser proxy's test switch that opens loopback on every port.
  if grep -F 'imperium-web feature "test-support"' <<<"$tree"; then
    echo "$package enables imperium-web's test-support feature in a normal build." >&2
    exit 1
  fi
done
# Positive controls: with dev edges the features are listed, so the greps above match the real
# format.
tree="$(cargo tree --locked -p imperium-github --edges all,features)"
grep -qF 'imperium-github feature "test-host"' <<<"$tree" || {
  echo "cargo tree no longer lists imperium-github's test-host feature; fix the leak check." >&2
  exit 1
}
tree="$(cargo tree --locked -p imperium-core --edges all,features)"
grep -qF 'imperium-web feature "test-support"' <<<"$tree" || {
  echo "cargo tree no longer lists imperium-web's test-support feature; fix the leak check." >&2
  exit 1
}
cargo clippy "${scope[@]}" --all-targets --locked -- -D warnings
# nextest does not run doctests, so they run on their own. A package with no library target (the
# desktop app is a binary) has none, and `cargo test --doc -p` on it is an error, so narrowed runs
# doctest only the packages that have a library; a narrowing with none skips the doctests.
if cargo nextest --version > /dev/null 2>&1; then
  cargo nextest run "${scope[@]}" --locked --no-fail-fast --no-tests=warn
  doc_scope=("${scope[@]}")
  if [ -n "${IMPERIUM_RUST_PACKAGES:-}" ]; then
    doc_scope=()
    python="$(command -v python3 || command -v python)"
    libs="$(cargo metadata --locked --no-deps --format-version 1 | "$python" -c '
import json, sys
wanted = set(sys.argv[1:])
for p in json.load(sys.stdin)["packages"]:
    if p["name"] in wanted and any(k in ("lib", "rlib", "proc-macro") for t in p["targets"] for k in t["kind"]):
        print(p["name"])
' $IMPERIUM_RUST_PACKAGES)"
    for crate in $libs; do doc_scope+=(-p "$crate"); done
  fi
  if [ "${#doc_scope[@]}" -gt 0 ]; then
    cargo test "${doc_scope[@]}" --doc --locked
  else
    echo "No affected package has a library target: skipping the doctests."
  fi
else
  cargo test "${scope[@]}" --locked
fi

# cargo test regenerates the protocol's TypeScript bindings; they must match what is checked in.
generated=packages/protocol/src/generated
untracked="$(git ls-files --others --exclude-standard -- "$generated")"
if ! git diff --quiet -- "$generated" || [ -n "$untracked" ]; then
  echo "Generated protocol types are out of date. Run cargo test and commit $generated:" >&2
  git status --short -- "$generated" >&2
  git --no-pager diff -- "$generated" >&2
  for file in $untracked; do
    echo "--- new file: $file" >&2
    cat "$file" >&2
  done
  exit 1
fi

# The same for the tool schemas the protocol crate exports; the prompts next to them are
# hand-written files, so this also catches stray or modified files there.
contract=crates/imperium-protocol/schemas
untracked="$(git ls-files --others --exclude-standard -- "$contract")"
if ! git diff --quiet -- "$contract" || [ -n "$untracked" ]; then
  echo "Exported tool schemas are out of date. Run cargo test and commit $contract:" >&2
  git status --short -- "$contract" >&2
  exit 1
fi

# Snapshots written by tests: the protocol's method names and the command-line help (the
# latter only where the test runs, on Linux). A change to either shows up here, in review.
snapshots="crates/imperium-protocol/snapshots crates/imperium-cli/snapshots"
# shellcheck disable=SC2086
untracked="$(git ls-files --others --exclude-standard -- $snapshots)"
# shellcheck disable=SC2086
if ! git diff --quiet -- $snapshots || [ -n "$untracked" ]; then
  echo "Snapshots are out of date. Run cargo test and commit what it writes:" >&2
  # shellcheck disable=SC2086
  git status --short -- $snapshots >&2
  # shellcheck disable=SC2086
  git --no-pager diff -- $snapshots >&2
  for file in $untracked; do
    echo "--- new file: $file" >&2
    cat "$file" >&2
  done
  exit 1
fi

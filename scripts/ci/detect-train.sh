#!/usr/bin/env bash
# Classify release train PRs. A missing diff requires the security checks.
set -euo pipefail

train=false
security=false
if [[ "${BASE_REF:-}" == release/* ]]; then
  train=true
fi

if [[ "$train" == true || ( "${BASE_REF:-}" == experimental && "${HEAD_REF:-}" == release/* ) ]]; then
  # Match the checked-out merge result against the base, including deletions and both sides of
  # renames. Cargo.lock on its own is routine; security-critical source, policy and CI are not.
  sensitive='^(\.github/(workflows|actions)/|\.cargo/|policy/|scripts/ci/|scripts/(check-rust|limited)\.sh$|deny\.toml$|rust-toolchain\.toml$'
  sensitive+='|crates/imperium-(sandbox|limits|pty|tools|script|script-worker|ipc|remote-proto)/|sidecars/cas/'
  sensitive+='|crates/imperium-core/src/(app_identity|approvals|auth|permissions|security|sandbox|plugin_install|plugin_records)([./]|$)'
  sensitive+='|apps/desktop/src-tauri/(capabilities/|src/plugin_approval\.rs$|tauri\.conf\.json$))'

  if ! [[ "${DIFF_BASE:-}" =~ ^[0-9a-f]{40}$ ]] ||
    ! changed="$(git -c core.quotePath=false diff --name-only --no-renames "$DIFF_BASE" HEAD)" ||
    [[ -z "$changed" ]] || grep -qE "$sensitive" <<< "$changed" || grep -q '^"' <<< "$changed"; then
    security=true
  fi
fi

case "$train:$security:${SECURITY_LABEL:-false}" in
  true:false:false) printf 'light=true\n' ;;
  *) printf 'light=false\n' ;;
esac
printf 'security=%s\n' "$security"

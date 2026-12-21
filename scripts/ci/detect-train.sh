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
  # Whole directories are listed, so that new files are covered without an edit here.
  sensitive='^(\.github/(workflows|actions)/|\.cargo/|policy/|harnesses/|scripts/|sidecars/|deploy/|runtimes/'
  sensitive+='|build-support/|tools/|packs/|packages/(client|mod-sdk)/|Cargo\.toml$|deny\.toml$|rust-toolchain\.toml$'
  sensitive+='|apps/desktop/(src-tauri/|index\.html$)'
  sensitive+='|apps/desktop/src/(connectors|daemon|mods|plugins|editor/preview)/'
  sensitive+='|apps/desktop/src/(panels/PreviewPanel|shared/panelWindows|settings/ModsSection|components/ApiSection)'
  # Interface files named after what they guard.
  sensitive+='|(apps/desktop|packages/ui)/src/.*([Pp]ermission|[Aa]pproval|[Tt]rust|[Ss]ecret|[Aa]uth|[Tt]akeover'
  sensitive+='|[Pp]airing|[Mm]odInstall|[Uu]serOnly|[Uu]serCall|[Oo]penExternal|[Aa]nswers))'
  # Every Rust crate is sensitive, new ones included, except those listed here.
  ordinary_crates='^crates/imperium-(automation|pets|phone-harness|cloud-fake|github-fake|relay-fake)/'

  if ! [[ "${DIFF_BASE:-}" =~ ^[0-9a-f]{40}$ ]] ||
    ! changed="$(git -c core.quotePath=false diff --name-only --no-renames "$DIFF_BASE" HEAD)" ||
    [[ -z "$changed" ]] || grep -qE "$sensitive" <<< "$changed" || grep -q '^"' <<< "$changed" ||
    [[ -n "$(grep '^crates/' <<< "$changed" | grep -vE "$ordinary_crates")" ]]; then
    security=true
  fi
fi

case "$train:$security:${SECURITY_LABEL:-false}" in
  true:false:false) printf 'light=true\n' ;;
  *) printf 'light=false\n' ;;
esac
printf 'security=%s\n' "$security"

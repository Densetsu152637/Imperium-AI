#!/usr/bin/env bash
# Report which parts of the repository exist, whether the change touches plugin approval's presence
# check (which the presence end-to-end test then gates) and whether it is more than documentation,
# as GitHub Actions step outputs. DIFF_BASE is the commit the change is compared with; empty or
# unreadable means "run it". EVENT_NAME is the workflow's event; only pull_request and merge_group
# may skip the code jobs, and only when base-green.sh (beside this script, given BASE_SHA, HEAD_SHA,
# GITHUB_REPOSITORY and GH_TOKEN) says the commit the change branched from passed CI.
set -euo pipefail

out="${GITHUB_OUTPUT:-/dev/stdout}"
has() { if [ -e "$1" ]; then echo true; else echo false; fi; }
{
  echo "rust=$(has Cargo.toml)"
  echo "web=$(has package.json)"
  echo "python=$(has sidecars/media/pyproject.toml)"
  echo "python_cas=$(has sidecars/cas/pyproject.toml)"
  echo "desktop=$(has apps/desktop/src-tauri/tauri.conf.json)"
  echo "harnesses=$(has harnesses/RATIO_REV)"
} >> "$out"

# The server image job (deploy/server) runs when the image's files exist and the change touches what
# the image is built from: its own folder, the Rust crates and lock the release binaries come from,
# the packaging script, the pins the compose overrides must match, and the workflow or this script.
server_exists="$(has deploy/server/Dockerfile)"
server_paths='^('
server_paths+='deploy/server/|crates/|Cargo\.lock|Cargo\.toml|rust-toolchain\.toml|policy/|pets/|'
server_paths+='runtimes/llama-cpp\.env|runtimes/vllm\.env|scripts/ci/package-cli\.sh|'
server_paths+='scripts/ci/install-linux-deps\.sh|scripts/ci/detect\.sh|\.github/workflows/ci\.yml'
server_paths+=')'

# The relay wire protocol's fuzz job (10 minutes of cargo fuzz) runs when the crate's fuzz target
# exists and the change touches the crate (its fuzz target included), the lockfile or toolchain, the
# fuzz script, the workflow or this script.
remote_proto_exists="$(has crates/imperium-remote-proto/fuzz/Cargo.toml)"
remote_proto_paths='^('
remote_proto_paths+='crates/imperium-remote-proto/|Cargo\.lock|Cargo\.toml|rust-toolchain\.toml|'
remote_proto_paths+='scripts/ci/fuzz-remote-proto\.sh|scripts/ci/detect\.sh|\.github/workflows/ci\.yml'
remote_proto_paths+=')'

# The paths the presence end-to-end test covers (.github/workflows/presence-e2e.yml): the approval
# flow, what it is built and run with, and this detection itself.
presence_paths='^('
presence_paths+='\.github/workflows/presence-e2e\.yml|\.github/workflows/ci\.yml|'
presence_paths+='scripts/ci/presence-e2e/|scripts/ci/detect\.sh|scripts/ci/install-linux-deps\.sh|'
presence_paths+='crates/imperium-core/src/app_identity/|crates/imperium-core/src/plugin_records\.rs|'
presence_paths+='crates/imperium-core/src/rpc/config\.rs|crates/imperium-core/src/server\.rs|'
presence_paths+='crates/imperium-core/src/plugin_install\.rs|crates/imperium-extensions/src/plugins\.rs|crates/imperium-extensions/src/plugins/|'
presence_paths+='crates/imperium-ipc/|'
presence_paths+='apps/desktop/src-tauri/src/plugin_approval\.rs|apps/desktop/src-tauri/src/main\.rs|'
presence_paths+='apps/desktop/src-tauri/capabilities/|apps/desktop/src-tauri/tauri\.conf\.json|'
presence_paths+='apps/desktop/src-tauri/linux/|Cargo\.lock'
presence_paths+=')'
# Documentation-only changes skip the build and test jobs when their base passed CI: every changed
# path is a Markdown file under docs/ that was added or modified. Nothing builds from or tests
# against docs/. Anything else is code: other Markdown (policy/ is compiled in, prompts are read by
# tests, a root AGENTS.md is read as project notes), other files under docs/, licences, workflows,
# scripts and harnesses. So is any deletion, type change or rename (read as a delete and an add).
docs_only_paths='^docs/.+[.]md$'
presence=true
server="$server_exists"
remote_proto="$remote_proto_exists"
code=true
docs_only=false
base_green=false
summary='no change set to classify, so everything runs'
base="${DIFF_BASE:-}"
if [ -n "$base" ] && [ "$base" != 0000000000000000000000000000000000000000 ] &&
  { git cat-file -e "$base^{commit}" 2>/dev/null || git fetch -q --no-tags --depth=1 origin "$base" 2>/dev/null; }; then
  # Without rename detection, a moved file lists its old path too, so moving watched code away
  # still runs the test.
  if git diff --name-only --no-renames "$base" HEAD | grep -qE "$presence_paths"; then
    presence=true
  else
    presence=false
  fi
  if [ "$server_exists" = true ] && ! git diff --name-only --no-renames "$base" HEAD | grep -qE "$server_paths"; then
    server=false
  fi
  if [ "$remote_proto_exists" = true ] &&
    ! git diff --name-only --no-renames "$base" HEAD | grep -qE "$remote_proto_paths"; then
    remote_proto=false
  fi
  # Only a pull request or a merge group may skip: a push to experimental or main runs everything.
  # An empty or unreadable diff runs everything too, and so does a path git has to quote.
  case "${EVENT_NAME:-}" in
    pull_request | merge_group)
      if changed="$(git diff --name-status --no-renames "$base" HEAD)" && [ -n "$changed" ]; then
        # The first line that is not an added or modified Markdown file under docs/.
        first_code="$(awk -F '	' -v docs="$docs_only_paths"           '!(($1 == "A" || $1 == "M") && $2 ~ docs) { print $1 " " $2; exit }' <<< "$changed")"
        summary="$(printf '%s\n' "$changed" | wc -l | tr -d ' ') changed paths; first non-docs path: ${first_code:-none}"
        if [ -z "$first_code" ]; then
          docs_only=true
          # Skip only when the commit the change branched from passed CI; any doubt runs everything.
          base_green="$(bash "$(dirname "$0")/base-green.sh" || true)"
          if [ "$base_green" = true ]; then
            code=false
          else
            base_green=false
            summary+="; its base has not passed CI, so everything runs"
          fi
        fi
      fi
      ;;
  esac
fi
{
  echo "presence=$presence"
  echo "server=$server"
  echo "remote_proto=$remote_proto"
  echo "docs_only=$docs_only"
  echo "base_green=$base_green"
  echo "code=$code"
} >> "$out"
# What was decided and why, in the step summary and the log.
echo "Change classification: code=$code docs_only=$docs_only base_green=$base_green (event ${EVENT_NAME:-none}): $summary" >&2
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  echo "Change classification: \`code=$code\` \`docs_only=$docs_only\` \`base_green=$base_green\` (event ${EVENT_NAME:-none}): $summary" >> "$GITHUB_STEP_SUMMARY"
fi

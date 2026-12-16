#!/usr/bin/env bash
# Tests affected.py on a small hand-made workspace: leaf, dependents, dev edges, global inputs,
# cross-package readers, always-run scanners and paths outside every package. Then checks that
# every source read across a package boundary in the real workspace is covered by a rule.
# Run by ci.yml's detect job, and runnable locally (needs python3).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT
cat > "$dir/meta.json" <<'JSON'
{"packages": [
 {"name": "imperium-protocol", "manifest_path": "/w/crates/imperium-protocol/Cargo.toml", "dependencies": []},
 {"name": "imperium-limits", "manifest_path": "/w/crates/imperium-limits/Cargo.toml", "dependencies": []},
 {"name": "imperium-sandbox", "manifest_path": "/w/crates/imperium-sandbox/Cargo.toml", "dependencies": [{"name": "imperium-limits"}]},
 {"name": "imperium-core", "manifest_path": "/w/crates/imperium-core/Cargo.toml", "dependencies": [{"name": "imperium-sandbox"}, {"name": "imperium-protocol"}]},
 {"name": "imperium-leaf", "manifest_path": "/w/crates/imperium-leaf/Cargo.toml", "dependencies": [{"name": "serde"}]},
 {"name": "imperium-tools", "manifest_path": "/w/crates/imperium-tools/Cargo.toml", "dependencies": []},
 {"name": "imperium-github-fake", "manifest_path": "/w/crates/imperium-github-fake/Cargo.toml", "dependencies": []},
 {"name": "imperium-cloud-fake", "manifest_path": "/w/crates/imperium-cloud-fake/Cargo.toml", "dependencies": []},
 {"name": "imperium-desktop", "manifest_path": "/w/apps/desktop/src-tauri/Cargo.toml", "dependencies": [{"name": "imperium-core"}]}
]}
JSON
check() { # what expected-output-line paths...
  local what="$1" want="$2" got
  shift 2
  printf '%s\n' "$@" > "$dir/changed"
  got="$(env -u GITHUB_OUTPUT -u GITHUB_STEP_SUMMARY python3 "$here/affected.py" --metadata "$dir/meta.json" --changed "$dir/changed" 2> /dev/null)"
  if ! grep -qx -- "$want" <<< "$got"; then
    echo "FAILED: $what: wanted '$want' in:" >&2
    echo "$got" >&2
    exit 1
  fi
  echo "ok: $what"
}
check "docs below the top level affect nothing" "rust_affected=false" docs/plans/roadmap.md
check "top-level docs reach the test that reads them" \
  "rust_packages=imperium-cloud-fake imperium-core imperium-desktop imperium-github-fake imperium-tools" docs/11-ci-cd.md
check "a leaf crate adds the workspace scanners" "rust_packages=imperium-cloud-fake imperium-github-fake imperium-leaf imperium-tools" \
  crates/imperium-leaf/src/lib.rs
check "dependents are included" \
  "rust_packages=imperium-cloud-fake imperium-core imperium-desktop imperium-github-fake imperium-limits imperium-sandbox imperium-tools" \
  crates/imperium-limits/src/lib.rs
check "the limits job follows its crate" "rust_limits=true" crates/imperium-limits/src/lib.rs
check "the confine job is untouched by it" "rust_confine=false" crates/imperium-limits/src/lib.rs
check "the scanners do not switch on the confine job" "rust_confine=false" crates/imperium-leaf/src/lib.rs
check "the protocol crate runs everything" "rust_scope=full" crates/imperium-protocol/src/lib.rs
check "Cargo.lock runs everything" "rust_scope=full" Cargo.lock
check ".github runs everything" "rust_scope=full" .github/workflows/ci.yml
check "an unknown path runs everything" "rust_scope=full" policy/rules.md
check "desktop TypeScript reaches the desktop tests that scan it" \
  "rust_packages=imperium-cloud-fake imperium-desktop imperium-github-fake imperium-tools" apps/desktop/src/App.tsx
check "the settings list is read by core as well" \
  "rust_packages=imperium-cloud-fake imperium-core imperium-desktop imperium-github-fake imperium-tools" \
  apps/desktop/src/settings/userOnlySettings.ts
check "desktop Rust read by core's test reaches core" \
  "rust_packages=imperium-cloud-fake imperium-core imperium-desktop imperium-github-fake imperium-tools" \
  apps/desktop/src-tauri/src/runtime_call.rs
check "packages/ affects nothing" "rust_affected=false" packages/ui/src/index.ts
check "a full run turns every job on" "rust_dbus=true" Cargo.toml

# Every source read across a package boundary in the real workspace must be covered by
# EXTRA_READERS or ALWAYS_RUN.
(cd "$here/../.." && python3 scripts/ci/affected.py --check-readers)

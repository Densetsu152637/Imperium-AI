#!/usr/bin/env bash
# Tests affected.py on a small hand-made workspace: leaf, dependents, dev edges, global inputs and
# paths outside every package. Run by ci.yml's detect job, and runnable locally (needs python3).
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
 {"name": "imperium-desktop", "manifest_path": "/w/apps/desktop/src-tauri/Cargo.toml", "dependencies": [{"name": "imperium-core"}]}
]}
JSON
check() { # what expected-output-line paths...
  local what="$1" want="$2" got
  shift 2
  printf '%s\n' "$@" > "$dir/changed"
  got="$(python3 "$here/affected.py" --metadata "$dir/meta.json" --changed "$dir/changed" 2> /dev/null)"
  if ! grep -qx -- "$want" <<< "$got"; then
    echo "FAILED: $what: wanted '$want' in:" >&2
    echo "$got" >&2
    exit 1
  fi
  echo "ok: $what"
}
check "docs only affects nothing" "rust_affected=false" docs/11-ci-cd.md
check "a leaf crate affects only itself" "rust_packages=imperium-leaf" crates/imperium-leaf/src/lib.rs
check "dependents are included" "rust_packages=imperium-core imperium-desktop imperium-limits imperium-sandbox" \
  crates/imperium-limits/src/lib.rs
check "the limits job follows its crate" "rust_limits=true" crates/imperium-limits/src/lib.rs
check "the confine job is untouched by it" "rust_confine=false" crates/imperium-limits/src/lib.rs
check "the protocol crate runs everything" "rust_scope=full" crates/imperium-protocol/src/lib.rs
check "Cargo.lock runs everything" "rust_scope=full" Cargo.lock
check ".github runs everything" "rust_scope=full" .github/workflows/ci.yml
check "an unknown path runs everything" "rust_scope=full" policy/rules.md
check "desktop TypeScript affects nothing" "rust_affected=false" apps/desktop/src/App.tsx
check "a full run turns every job on" "rust_dbus=true" Cargo.toml

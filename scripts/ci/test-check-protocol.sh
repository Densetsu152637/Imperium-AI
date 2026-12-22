#!/usr/bin/env bash
# Tests `check-rust.sh protocol` on a scratch repository with a stand-in cargo that only writes
# files, as imperium-protocol's tests do: stale, missing and left-over generated types must fail,
# and current ones must pass. Run by ci.yml's detect job, and runnable locally.
set -euo pipefail

check="$(cd "$(dirname "$0")/.." && pwd)/check-rust.sh"
repo="$(mktemp -d)"
stub="$(mktemp -d)"
trap 'rm -rf "$repo" "$stub"' EXIT

# Writes one type, the text EXPORTED, and refuses anything but the protocol crate's tests.
cat > "$stub/cargo" <<'STUB'
#!/usr/bin/env bash
[ "$*" = 'test --locked -p imperium-protocol' ] || exit 99
[ "${CARGO_FAILS:-}" != 1 ] || exit 101
mkdir -p packages/protocol/src/generated
printf '%s\n' "$EXPORTED" > packages/protocol/src/generated/Type.ts
STUB
chmod +x "$stub/cargo"

cd "$repo"
git init -q
git config user.email ci@example.invalid
git config user.name ci
mkdir -p packages/protocol/src/generated crates/imperium-protocol/schemas \
  crates/imperium-protocol/snapshots crates/imperium-cli/snapshots
printf 'current\n' > packages/protocol/src/generated/Type.ts
git add -A
git commit -qm base

expect() { # expect <what> <pass|fail> <exported text> [cargo fails]
  local got=pass
  PATH="$stub:$PATH" EXPORTED="$3" CARGO_FAILS="${4:-}" IMPERIUM_LIMITED=1 bash "$check" protocol \
    > /dev/null 2>&1 || got=fail
  if [ "$got" != "$2" ]; then
    echo "FAILED: $1: expected $2, got $got" >&2
    exit 1
  fi
  echo "ok: $1"
  git reset -q --hard HEAD
  git clean -qfd
}

expect "current generated types" pass current
expect "stale generated types" fail changed
expect "a failing test run" fail current 1

printf 'gone\n' > packages/protocol/src/generated/Removed.ts
git add -A
git commit -qm 'a type the crate no longer has'
expect "a left-over file of a removed type" fail current

git rm -q packages/protocol/src/generated/Removed.ts packages/protocol/src/generated/Type.ts
git commit -qm 'bindings never committed'
expect "a generated type that was not committed" fail current

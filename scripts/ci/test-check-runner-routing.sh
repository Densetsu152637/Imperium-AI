#!/usr/bin/env bash
# Tests check-runner-routing.py: the real workflows pass, and copies with the guard weakened fail.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$here/../.."
check="$here/check-runner-routing.py"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT

python3 "$check" "$root"/.github/workflows/*.y*ml > /dev/null
echo "ok: the workflows route self-hosted runners only for the owner's pull requests"

expect_fail() { # what file
  if python3 "$check" "$2" > /dev/null 2>&1; then
    echo "FAILED: $1 was not caught" >&2
    exit 1
  fi
  echo "ok: $1 is caught"
}
workflow() { # runs-on-value
  printf 'jobs:\n  a:\n    runs-on: %s\n    steps: []\n' "$1" > "$dir/w.yml"
}
owner="github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository && github.event.pull_request.user.login == 'Densetsu152637'"
local_json="fromJSON('[\"self-hosted\",\"Windows\",\"imperium-local\"]')"

workflow "\${{ ($owner && vars.IMPERIUM_LOCAL_RUNNERS != 'off') && $local_json || 'ubuntu-latest' }}"
python3 "$check" "$dir/w.yml" > /dev/null
echo "ok: a well-formed routing passes"

workflow "\${{ (github.event_name == 'pull_request' && vars.IMPERIUM_LOCAL_RUNNERS != 'off') && $local_json || 'ubuntu-latest' }}"
expect_fail "a missing owner check" "$dir/w.yml"
workflow "\${{ (github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository && vars.IMPERIUM_LOCAL_RUNNERS != 'off') && $local_json || 'ubuntu-latest' }}"
expect_fail "a missing user check" "$dir/w.yml"
workflow "\${{ ($owner) && $local_json || 'ubuntu-latest' }}"
expect_fail "a missing kill switch" "$dir/w.yml"
workflow "\${{ ($owner || github.event_name == 'push') && $local_json || 'ubuntu-latest' }}"
expect_fail "an extra alternative in the guard" "$dir/w.yml"
workflow "[self-hosted, Linux, imperium-local-linux]"
expect_fail "an unconditional self-hosted label" "$dir/w.yml"
printf 'jobs:\n  a:\n    runs-on:\n      - self-hosted\n      - Windows\n' > "$dir/w.yml"
expect_fail "a multi-line self-hosted list" "$dir/w.yml"
workflow "ubuntu-latest"
python3 "$check" "$dir/w.yml" > /dev/null
echo "ok: a hosted runs-on needs no guard"

# A local label in the fallback branch, behind a guard that is true for everyone else.
workflow "\${{ ($owner && vars.IMPERIUM_LOCAL_RUNNERS != 'off') && 'ubuntu-latest' || $local_json }}"
expect_fail "a self-hosted label in the fallback branch" "$dir/w.yml"
# The label reaches runs-on through a matrix, an output or fromJSON of something else.
printf 'jobs:
  a:
    strategy:
      matrix:
        os: [ubuntu-latest, self-hosted]
    runs-on: ${{ matrix.os }}
    steps: []
' > "$dir/w.yml"
expect_fail "self-hosted in a matrix" "$dir/w.yml"
printf 'jobs:
  a:
    strategy:
      matrix:
        os: [ubuntu-latest, "imperium-local"]
    runs-on: ${{ matrix.os }}
    steps: []
' > "$dir/w.yml"
expect_fail "the local label in a matrix" "$dir/w.yml"
workflow "\${{ fromJSON(needs.pick.outputs.runner) }}"
printf '  env:
    R: self-hosted
' >> "$dir/w.yml"
expect_fail "a self-hosted label in env" "$dir/w.yml"
workflow "\${{ ($owner && vars.IMPERIUM_LOCAL_RUNNERS != 'off') && $local_json || fromJSON(needs.pick.outputs.runner) }}"
expect_fail "an unchecked fromJSON fallback" "$dir/w.yml"
# The guard covers the .yaml extension too, through the default glob.
mkdir -p "$dir/repo/.github/workflows"
printf 'jobs:
  a:
    runs-on: [self-hosted]
    steps: []
' > "$dir/repo/.github/workflows/bad.yaml"
if (cd "$dir/repo" && python3 "$check" > /dev/null 2>&1); then
  echo "FAILED: a .yaml workflow was not scanned" >&2
  exit 1
fi
echo "ok: a .yaml workflow is scanned"

#!/usr/bin/env bash
# Tests check-runner-routing.py: the real workflows pass, allowed forms pass, and every bypass
# tried against it (weakened guards, labels in the fallback, inner `||`, quoted `#`, default
# labels, computed labels, matrices, env, .yaml files) fails.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$here/../.."
check="$here/check-runner-routing.py"
dir="$(mktemp -d)"
trap 'rm -rf "$dir"' EXIT

python3 "$check" "$root"/.github/workflows/*.y*ml > /dev/null
echo "ok: the real workflows pass"

owner="github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository && github.event.pull_request.user.login == 'Densetsu152637'"
guard="($owner && vars.IMPERIUM_LOCAL_RUNNERS != 'off')"
local_json="fromJSON('[\"imperium-local\"]')"

# write FILE RUNS-ON [EXTRA JOB LINES...]: one job whose runs-on is the second argument, as YAML.
write() {
  local file="$1" runs_on="$2"
  shift 2
  { printf 'jobs:\n  a:\n    runs-on: %s\n' "$runs_on"; printf '%s\n' "$@"; printf '    steps: []\n'; } > "$file"
}
expect_ok() { # what runs-on [extra lines]
  local what="$1"
  shift
  write "$dir/w.yml" "$@"
  python3 "$check" "$dir/w.yml" > /dev/null || { echo "FAILED: $what was rejected" >&2; exit 1; }
  echo "ok: $what passes"
}
expect_fail() { # what runs-on [extra lines]
  local what="$1"
  shift
  write "$dir/w.yml" "$@"
  if python3 "$check" "$dir/w.yml" > /dev/null 2>&1; then
    echo "FAILED: $what was not caught" >&2
    exit 1
  fi
  echo "ok: $what is caught"
}

matrix_hosted=("    strategy:" "      matrix:" "        os: [ubuntu-latest, macos-latest]")
matrix_local=("    strategy:" "      matrix:" "        os: [ubuntu-latest, windows-latest]" "        include:"
  "          - { os: ubuntu-latest, runner: ubuntu-latest }" "          - { os: windows-latest, runner: \"imperium-local\" }")

expect_ok "a hosted label" "ubuntu-latest"
expect_ok "a hosted arm label" "ubuntu-24.04-arm"
expect_ok "a hosted matrix" '${{ matrix.os }}' "${matrix_hosted[@]}"
expect_ok "the guarded form" "\${{ $guard && $local_json || 'ubuntu-latest' }}"
expect_ok "the guarded form with a local matrix" "\${{ $guard && matrix.runner || matrix.os }}" "${matrix_local[@]}"

expect_fail "a missing owner check" "\${{ (github.event_name == 'pull_request' && vars.IMPERIUM_LOCAL_RUNNERS != 'off') && $local_json || 'ubuntu-latest' }}"
expect_fail "a missing user check" "\${{ (github.event_name == 'pull_request' && github.event.pull_request.head.repo.full_name == github.repository && vars.IMPERIUM_LOCAL_RUNNERS != 'off') && $local_json || 'ubuntu-latest' }}"
expect_fail "a missing kill switch" "\${{ ($owner) && $local_json || 'ubuntu-latest' }}"
expect_fail "an extra alternative in the guard" "\${{ ($owner || github.event_name == 'push') && $local_json || 'ubuntu-latest' }}"
expect_fail "an unconditional local label" "imperium-local"
expect_fail "an unconditional self-hosted list" "[self-hosted, Linux]"
expect_fail "a label in the fallback branch" "\${{ $guard && 'ubuntu-latest' || $local_json }}"
expect_fail "an inner ||" "\${{ $guard && 'ubuntu-latest' || fromJSON('[\"self-hosted\"]') || 'ubuntu-latest' }}"
expect_fail "an unchecked fromJSON fallback" "\${{ $guard && $local_json || fromJSON(needs.pick.outputs.runner) }}"
expect_fail "a self-hosted label among the local ones" "\${{ $guard && fromJSON('[\"self-hosted\",\"imperium-local\"]') || 'ubuntu-latest' }}"
expect_fail "a default label (windows)" "[windows]"
expect_fail "a default label (Linux)" "[Linux, X64]"
expect_fail "a computed label" "\${{ format('{0}-hosted','self') }}"
expect_fail "a computed label in the local branch" "\${{ $guard && format('{0}-local','imperium') || 'ubuntu-latest' }}"
expect_fail "toJSON in runs-on" "\${{ toJSON(github.event_name) }}"
expect_fail "a variable in runs-on" "\${{ vars.RUNNER }}"
expect_fail "a job output in runs-on" "\${{ needs.pick.outputs.runner }}"
expect_fail "a list" "[ubuntu-latest]"
expect_fail "a self-hosted label in a matrix" '${{ matrix.os }}' "    strategy:" "      matrix:" "        os: [ubuntu-latest, self-hosted]"
expect_fail "a quoted # hiding a matrix label" '${{ matrix.os }}' "    strategy:" "      matrix:" "        os: [\"a #\", \"self-hosted\"]"
expect_fail "a local label in an unguarded matrix" '${{ matrix.os }}' "    strategy:" "      matrix:" "        os: [ubuntu-latest, \"imperium-local\"]"
expect_fail "a matrix include with a bad label" '${{ matrix.os }}' "${matrix_hosted[@]}" "        include:" "          - { os: self-hosted }"
expect_fail "a matrix value that is an expression" '${{ matrix.os }}' "    strategy:" "      matrix:" "        os: \${{ fromJSON(needs.pick.outputs.os) }}"
expect_fail "a self-hosted label in env" "ubuntu-latest" "    env:" "      R: self-hosted"
expect_fail "a local label in a reusable workflow input" "ubuntu-latest" "    with:" "      runner: imperium-local"

# A reusable workflow of another repository has a runs-on this guard cannot see.
printf 'jobs:
  a:
    uses: someone/else/.github/workflows/x.yml@main
' > "$dir/w.yml"
if python3 "$check" "$dir/w.yml" > /dev/null 2>&1; then
  echo "FAILED: a remote reusable workflow was not caught" >&2
  exit 1
fi
echo "ok: a remote reusable workflow is caught"
printf 'jobs:
  a:
    uses: ./.github/workflows/x.yml
' > "$dir/w.yml"
python3 "$check" "$dir/w.yml" > /dev/null || { echo "FAILED: a local reusable workflow was rejected" >&2; exit 1; }
echo "ok: a local reusable workflow passes"
# A duplicate key would make PyYAML keep the last one.
printf 'jobs:
  a:
    runs-on: %s
    runs-on: ubuntu-latest
    steps: []
' "\${{ $guard && $local_json || 'ubuntu-latest' }}" > "$dir/w.yml"
if python3 "$check" "$dir/w.yml" > /dev/null 2>&1; then
  echo "FAILED: a duplicate runs-on was not caught" >&2
  exit 1
fi
echo "ok: a duplicate runs-on is caught"
printf 'jobs:
  a:
    runs-on: ubuntu-latest
    env: {A: 1}
    env: {B: 2}
    steps: []
' > "$dir/w.yml"
if python3 "$check" "$dir/w.yml" > /dev/null 2>&1; then
  echo "FAILED: a duplicate key was not caught" >&2
  exit 1
fi
echo "ok: a duplicate key elsewhere is caught"

# The .yaml extension is scanned by the default glob.
mkdir -p "$dir/repo/.github/workflows"
printf 'jobs:\n  a:\n    runs-on: [self-hosted]\n    steps: []\n' > "$dir/repo/.github/workflows/bad.yaml"
if (cd "$dir/repo" && python3 "$check" > /dev/null 2>&1); then
  echo "FAILED: a .yaml workflow was not scanned" >&2
  exit 1
fi
echo "ok: a .yaml workflow is scanned"

# A matrix generated by scripts/ci/build-matrix.sh is accepted only while the maker job is pinned to
# that script, the script passes the rows file's runners through, and every runner there is hosted.
gen="$dir/gen"
setup_gen() { # copies the real script and rows into a scratch repository and writes the workflow
  rm -rf "$gen"
  mkdir -p "$gen/.github/workflows" "$gen/scripts/ci"
  cp "$root/scripts/ci/build-matrix.sh" "$root/scripts/ci/build-matrix.rows" "$gen/scripts/ci/"
  printf 'jobs:
  matrix:
    runs-on: ubuntu-latest
    outputs:
      matrix: %s
    steps:
%s
  bundle:
    needs: matrix
    strategy:
      matrix: ${{ fromJSON(needs.matrix.outputs.matrix) }}
    runs-on: ${{ matrix.runner }}
    steps: []
' "$1" "$2" > "$gen/.github/workflows/w.yml"
}
pinned_out='${{ steps.m.outputs.matrix }}'
pinned_steps='      - id: m
        run: bash scripts/ci/build-matrix.sh all arm64'
gen_ok() {
  python3 "$check" "$gen/.github/workflows/w.yml" > /dev/null || { echo "FAILED: $1 was rejected" >&2; exit 1; }
  echo "ok: $1 passes"
}
gen_fail() {
  if python3 "$check" "$gen/.github/workflows/w.yml" > /dev/null 2>&1; then
    echo "FAILED: $1 was not caught" >&2
    exit 1
  fi
  echo "ok: $1 is caught"
}
setup_gen "$pinned_out" "$pinned_steps"
gen_ok "a generated hosted matrix"
# F1: the maker job's output must be exactly one pinned step's output.
setup_gen '${{ github.event.pull_request.title }}' '      - run: echo scripts/ci/build-matrix.sh'
gen_fail "a matrix output taken from the pull request title"
setup_gen "$pinned_out" '      - id: m
        run: echo "matrix={\"include\":[{\"runner\":\"imperium-local\"}]}" >> "$GITHUB_OUTPUT"; bash scripts/ci/build-matrix.sh'
gen_fail "a pinned step that also writes the output itself"
setup_gen "$pinned_out" "$pinned_steps
      - run: echo 'matrix={\"include\":[{\"runner\":\"x\"}]}' >> \$GITHUB_OUTPUT"
gen_fail "another step writing to GITHUB_OUTPUT"
setup_gen "$pinned_out" "      - id: m
        env: {BASH_ENV: x}
        run: bash scripts/ci/build-matrix.sh all arm64"
gen_fail "an environment that changes how the pinned step runs"
# F2: rows are data, parsed in full, hosted labels only.
for bad in 'imperium-local' 'acme-box' 'imperium-loc""al' 'ubuntu-latest extra-field-makes-six x y z w'; do
  setup_gen "$pinned_out" "$pinned_steps"
  sed -i "s/^macos-arm64 macos-latest/macos-arm64 $bad/" "$gen/scripts/ci/build-matrix.rows"
  gen_fail "the rows file with the runner '$bad'"
done
setup_gen "$pinned_out" "$pinned_steps"
printf '\nmacos-x imperium-local a b c\n' >> "$gen/scripts/ci/build-matrix.rows"
gen_fail "an extra rows-file row with a local runner"
setup_gen "$pinned_out" "$pinned_steps"
sed -i 's/^done < .*/done < "$(dirname "$0")\/build-matrix.rows"\nrows+=("macos-z imperium-local a b c")/' "$gen/scripts/ci/build-matrix.sh"
gen_fail "a row appended inside the script"
setup_gen "$pinned_out" "$pinned_steps"
sed -i 's/^  family="\${id%%-\*}"/  runner=imperium-local\n  family="${id%%-*}"/' "$gen/scripts/ci/build-matrix.sh"
gen_fail "the script overwriting the runner"
setup_gen "$pinned_out" "$pinned_steps"
rm "$gen/scripts/ci/build-matrix.rows"
gen_fail "a generated matrix without its rows file"
setup_gen "$pinned_out" "$pinned_steps"
rm "$gen/scripts/ci/build-matrix.sh"
gen_fail "a generated matrix without its script"

# An axis chosen between two literal lists of labels is accepted only with the one exact condition.
cond="github.base_ref == 'main' || github.ref == 'refs/heads/main' || startsWith(github.ref, 'refs/tags/') || startsWith(github.ref, 'refs/heads/gh-readonly-queue/main/')"
choice() { printf '${{ fromJSON((%s) && %s || %s) }}' "$1" "$2" "$3"; }
ok_list="'[\"ubuntu-latest\",\"macos-latest\"]'"
short_list="'[\"ubuntu-latest\"]'"
bad_list="'[\"ubuntu-latest\",\"acme-box\"]'"
expect_ok "a hosted literal choice of matrix lists" '${{ matrix.os }}' "    strategy:" "      matrix:" "        os: $(choice "$cond" "$ok_list" "$short_list")"
expect_fail "a non-hosted label in a literal choice (no self-hosted or imperium-local text)" '${{ matrix.os }}' "    strategy:" "      matrix:" "        os: $(choice "$cond" "$bad_list" "$short_list")"
expect_fail "a self-hosted label in a literal choice" '${{ matrix.os }}' "    strategy:" "      matrix:" "        os: $(choice "$cond" "'[\"self-hosted\"]'" "$short_list")"
# F3: the condition is the one exact text; it cannot close its parenthesis or build a label.
expect_fail "a condition that closes its own parenthesis" '${{ matrix.os }}' "    strategy:" "      matrix:" "        os: $(choice "false) || github.event.pull_request.title || (false" "$ok_list" "$short_list")"
expect_fail "a format() label inside the condition" '${{ matrix.os }}' "    strategy:" "      matrix:" "        os: $(choice "false) || format('[\"{0}-{1}\"]', 'acme', 'box') || (false" "$ok_list" "$short_list")"
expect_fail "a different condition" '${{ matrix.os }}' "    strategy:" "      matrix:" "        os: $(choice "github.event.pull_request.title" "$ok_list" "$short_list")"
expect_fail "a literal choice where a label is built with format()" '${{ matrix.os }}' "    strategy:" "      matrix:" "        os: \${{ fromJSON(format('[\"{0}-local\"]', 'imperium')) }}"

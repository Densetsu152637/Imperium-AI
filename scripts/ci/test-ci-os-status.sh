#!/usr/bin/env bash
# Exercise ci-os-status.sh against same-SHA workflow runs on different branches.
set -euo pipefail
cd "$(dirname "$0")/../.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export PATH="$work:$PATH"
export GITHUB_REPOSITORY=owner/repo CI_WAIT_MINUTES=0 GITHUB_OUTPUT=/dev/stdout GITHUB_STEP_SUMMARY=/dev/null
export CI_TEST_SHA=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
export CI_TEST_RUNS="$work/runs.json"

cat > "$work/gh" <<'STUB'
#!/usr/bin/env bash
set -euo pipefail
[[ "$1" == api ]] || exit 2
shift
if [[ "$1" == --paginate ]]; then shift; fi
case "$1" in
  "repos/owner/repo/actions/workflows/ci.yml/runs?branch=experimental&head_sha=$CI_TEST_SHA&event=push&per_page=20")
    cat "$CI_TEST_RUNS" ;;
  "repos/owner/repo/actions/runs/"*/jobs*)
    conclusion=success
    if [[ "$1" == */41/jobs* ]]; then conclusion=failure; fi
    jq -cn --arg c "$conclusion" '{name: "rust (ubuntu-22.04)", status: "completed", conclusion: $c}' ;;
  "repos/owner/repo/actions/runs/"*)
    jq --arg id "${1##*/}" '.workflow_runs[] | select((.id | tostring) == $id)' "$CI_TEST_RUNS" ;;
  *) exit 2 ;;
esac
STUB
chmod +x "$work/gh"

jq -n --arg sha "$CI_TEST_SHA" '
  def run($id; $branch; $event):
    {id: $id, head_branch: $branch, event: $event, head_sha: $sha, status: "completed",
     path: ".github/workflows/ci.yml", head_repository: {full_name: "owner/repo"}};
  {workflow_runs: [run(41; "experimental"; "push"), run(42; "experimental"; "push"),
    run(43; "train/release/fixture"; "push"), run(44; "experimental"; "pull_request"),
    (run(45; "experimental"; "push") | .head_sha = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")] }
' > "$CI_TEST_RUNS"

expect() {
  local what="$1" want="$2" got
  got="$(CI_RUN_ID="$3" bash scripts/ci/ci-os-status.sh "$CI_TEST_SHA" linux | sed -n 's/^passed=//p')"
  if [[ "$got" != "$want" ]]; then
    printf 'FAIL %s: expected %s, got %s\n' "$what" "$want" "$got" >&2
    exit 1
  fi
}
expect "manual picks newest matching experimental push" true ""
expect "automatic uses its exact older experimental push" false 41
expect "automatic uses its exact green experimental push" true 42
expect "same-SHA staging push supplies no verdict" false 43
expect "same-SHA pull request supplies no verdict" false 44
expect "another SHA supplies no verdict" false 45
# The only experimental push left is red. Same-SHA PR and staging runs still have green jobs.
jq 'del(.workflow_runs[] | select(.id == 42))' "$CI_TEST_RUNS" > "$work/manual.json"
mv "$work/manual.json" "$CI_TEST_RUNS"
expect "manual cannot use same-SHA PR or staging success" false ""

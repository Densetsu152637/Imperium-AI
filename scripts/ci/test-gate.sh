#!/usr/bin/env bash
# Tests gate.sh, the `CI gate` verdict, on hand-made `needs` objects: a skipped build or test job
# passes only when its code does not exist or on the documentation fast path. Run by ci.yml's
# detect job, and runnable locally (needs jq).
set -euo pipefail

gate="$(cd "$(dirname "$0")" && pwd)/gate.sh"
heavy='rust deny script-worker limits limits-dbus confine-24 sandbox-noble web python python-cas harnesses presence-e2e server remote-proto-fuzz'

# needs code docs_only base_green heavy-result [job=result...]: a needs object with every heavy job
# at heavy-result, every component present, presence true, and the overrides applied.
needs() {
  local code="$1" docs_only="$2" base_green="$3" heavy_result="$4" json job
  shift 4
  json="$(jq -n --arg code "$code" --arg d "$docs_only" --arg b "$base_green" '{
    detect: {result: "success", outputs: {rust: "true", web: "true", python: "true",
      python_cas: "true", harnesses: "true", presence: "true", server: "true", remote_proto: "true", rust_affected: "true",
      rust_script_worker: "true", rust_limits: "true", rust_confine: "true", rust_sandbox: "true",
      rust_dbus: "true", code: $code, docs_only: $d,
      base_green: $b}},
    docs: {result: "success", outputs: {}}, workflows: {result: "success", outputs: {}},
    source: {result: "success", outputs: {}}, lint: {result: "success", outputs: {}}}')"
  for job in $heavy; do
    json="$(jq --arg j "$job" --arg r "$heavy_result" '.[$j] = {result: $r, outputs: {}}' <<< "$json")"
  done
  for override in "$@"; do
    case "$override" in
      output:*)
        override="${override#output:}"
        json="$(jq --arg k "${override%%=*}" --arg v "${override#*=}" '.detect.outputs[$k] = $v' <<< "$json")"
        ;;
      *) json="$(jq --arg j "${override%%=*}" --arg r "${override#*=}" '.[$j] = {result: $r, outputs: {}}' <<< "$json")" ;;
    esac
  done
  printf '%s' "$json"
}

expect() {
  local what="$1" want="$2" got
  shift 2
  if OS_FAMILIES="${OS_FAMILIES:-}" NEEDS="$(needs "$@")" bash "$gate" > /dev/null 2>&1; then got=pass; else got=fail; fi
  if [ "$got" != "$want" ]; then
    echo "FAILED: $what: got $got, expected $want" >&2
    exit 1
  fi
  echo "ok: $what: $got"
}

expect "code, every job passed" pass true false false success
expect "code, a heavy job skipped" fail true false false success rust=skipped
expect "code, a heavy job failed" fail true false false success web=failure
expect "code, a heavy job cancelled" fail true false false success deny=cancelled
expect "code, no presence change skips presence-e2e" pass true false false success \
  presence-e2e=skipped output:presence=false
expect "code, presence-e2e ran without a presence change" fail true false false success output:presence=false
expect "code, no CAS sidecar skips python-cas" pass true false false success \
  python-cas=skipped output:python_cas=false
expect "lint skipped (a push)" pass true false false success lint=skipped
expect "lint failed" fail true false false success lint=failure
expect "lint cancelled" fail true false false success lint=cancelled
expect "nothing affected skips rust" pass true false false success rust=skipped output:rust_affected=false
expect "rust skipped though affected" fail true false false success rust=skipped
expect "script-worker unaffected skips it" pass true false false success \
  script-worker=skipped output:rust_script_worker=false
expect "script-worker ran though unaffected" fail true false false success output:rust_script_worker=false
expect "code, no server change skips the server job" pass true false false success \
  server=skipped output:server=false
expect "code, the server job ran without a server change" fail true false false success output:server=false
expect "code, no relay protocol change skips the fuzz job" pass true false false success \
  remote-proto-fuzz=skipped output:remote_proto=false
expect "code, the fuzz job ran without a relay protocol change" fail true false false success \
  output:remote_proto=false
expect "code, the fuzz job failed" fail true false false success remote-proto-fuzz=failure
expect "fast path, everything heavy skipped" pass false true true skipped
expect "fast path, a heavy job ran anyway" fail false true true skipped rust=success
expect "code=false without docs_only" fail false false true skipped
expect "code=false without base_green" fail false true false skipped
expect "docs only on a red base, heavy jobs skipped" fail true true false skipped
expect "no code output" fail "" false false skipped
expect "detect failed" fail true false false success detect=failure
expect "docs failed" fail true false false success docs=failure
expect "an unknown job skipped off the fast path" fail true false false success extra=skipped
expect "an unknown job skipped on the fast path" pass false true true skipped extra=skipped
expect "an unknown job failed on the fast path" fail false true true skipped extra=failure
expect "an unknown job passed" pass true false false success extra=success

# A pull request into experimental: the OS-specific families are judged by gate-any-os.sh (tested in
# test-gate-any-os.sh) and are not in the gate's needs, so gate.sh must neither check nor miss them;
# every OS-independent job still has to pass.
fam='rust script-worker limits python-cas presence-e2e'
OS_FAMILIES="$fam" expect "experimental PR, every job passed" pass true false false success
OS_FAMILIES="$fam" expect "experimental PR, an OS family job failed (judged elsewhere)" pass true false false success rust=failure
OS_FAMILIES="$fam" expect "experimental PR, an OS-independent job failed" fail true false false success web=failure
OS_FAMILIES="$fam" expect "experimental PR, deny failed" fail true false false success deny=failure
OS_FAMILIES="$fam" expect "experimental PR, an OS-independent job skipped" fail true false false success server=skipped
OS_FAMILIES="$fam" expect "experimental PR, docs failed" fail true false false success docs=failure
OS_FAMILIES="$fam" expect "experimental PR, fast path" pass false true true skipped
expect "main PR, an OS family job failed" fail true false false success limits=failure

# gate.sh's list of build and test jobs matches ci.yml: every job whose `if:` asks for
# needs.detect.outputs.code == 'true' is listed, with the other detect output its `if:` asks for.
# A pull request that adds such a job without listing it fails here, by name.
ci="$(cd "$(dirname "$0")/../.." && pwd)/.github/workflows/ci.yml"
from_ci="$(awk '
  /^jobs:/ { in_jobs = 1; next }
  in_jobs && /^  [A-Za-z0-9_-]+:[[:space:]]*$/ { job = $1; sub(/:$/, "", job); next }
  in_jobs && /^    if:/ && /needs\.detect\.outputs\.code == .true./ {
    line = $0; outputs = ""
    while (match(line, /needs\.detect\.outputs\.[a-z_]+ == .true./)) {
      name = substr(line, RSTART + 21, RLENGTH - 21)
      sub(/ == .true.$/, "", name)
      if (name != "code") outputs = outputs (outputs == "" ? "" : ",") name
      line = substr(line, RSTART + RLENGTH)
    }
    print job ":" outputs
  }' "$ci" | sort)"
# The heavy= assignment (and the known= line after it) in gate.sh, which are plain strings.
from_gate="$(bash -c 'eval "$(sed -n "/^heavy=/,/^known=/p" "$1")"; printf "%s\n" $heavy' _ "$gate" | sort)"
if [ -z "$from_ci" ] || [ "$from_ci" != "$from_gate" ]; then
  echo "FAILED: gate.sh's heavy list and ci.yml's build and test jobs differ (< ci.yml, > gate.sh):" >&2
  diff <(printf '%s\n' "$from_ci") <(printf '%s\n' "$from_gate") >&2 || true
  exit 1
fi
echo "ok: gate.sh lists every build and test job of ci.yml: $(tr '\n' ' ' <<< "$from_ci")"

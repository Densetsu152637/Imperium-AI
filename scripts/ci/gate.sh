#!/usr/bin/env bash
# The `CI gate` job's verdict. NEEDS is `toJSON(needs)` of the gate job: each job's result and the
# detect job's outputs. It fails when:
#   - detect, docs, workflows or source branch did not succeed;
#   - detect's `code` is not `true`, unless it is `false` with `docs_only=true` and
#     `base_green=true` (the documentation fast path);
#   - a build or test job whose code exists did not succeed while `code=true`, or ran when it should
#     have been skipped;
#   - any other job neither succeeded nor was skipped on the fast path;
#   - lint failed or was cancelled (it runs on pull requests only, so skipped is fine);
#   - a draft pull request (detect's draft=true, heavy=false) ran a build or test job: a draft runs
#     detect, lint, docs, workflows and the source check only, and full CI starts when it is marked
#     ready for review.
# So a heavy job may be skipped only because its code does not exist (the detect output named
# beside it below) or because the fast path or a draft applies. Needs jq.
#
# OS_FAMILIES (space separated job names, set only on a pull request into experimental): jobs whose OS
# legs gate-any-os.sh judges (at least one green leg) instead; they are not among the gate's needs, so
# they are not checked here. INFORMATIONAL (space separated job names, likewise only on a pull request
# into experimental): jobs that report but do not gate there, left out of the gate's needs and
# not checked here (gate-any-os.sh requires some of them for a `security` pull request). Everything
# else, the OS-independent jobs, is checked as above.
set -euo pipefail

needs="${NEEDS:?NEEDS must hold toJSON(needs)}"
failed=0
fail() {
  echo "::error::$*"
  failed=1
}
result() { jq -r --arg job "$1" '.[$job].result // "missing"' <<< "$needs"; }
output() { jq -r --arg key "$1" '.detect.outputs[$key] // ""' <<< "$needs"; }

for job in detect docs workflows source; do
  got="$(result "$job")"
  if [ "$got" != success ]; then fail "$job: $got"; fi
done

code="$(output code)"
fast=false
case "$code" in
  true) ;;
  false)
    if [ "$(output docs_only)" = true ] && [ "$(output base_green)" = true ]; then
      fast=true
    else
      fail "detect gave code=false without docs_only=true and base_green=true"
    fi
    ;;
  *) fail "detect gave no code output (got '$code')" ;;
esac

# detect's heavy output: code and not a draft pull request. A caller that sets none (the tests'
# fixtures) gets code.
heavy_run="$(output heavy)"
if [ -z "$heavy_run" ]; then heavy_run="$code"; fi
light=false
if [ "$code" = true ] && [ "$heavy_run" != true ]; then
  if [ "$(output draft)" = true ]; then
    light=true
  else
    fail "detect gave heavy=$heavy_run for code=true without a draft pull request"
  fi
fi

# The fast-fail lint job runs on pull requests only: success or skipped, never failed or cancelled.
lint="$(result lint)"
if [ "$lint" != success ] && [ "$lint" != skipped ]; then fail "lint: $lint"; fi

# Each build or test job, and the detect output that says whether its code exists (presence: the
# change touches the plugin approval paths; server: deploy/server exists and the change touches what
# the image is built from; remote_proto: the relay protocol's fuzz target exists and the change
# touches the crate).
heavy='rust:rust deny:rust script-worker:rust limits:rust limits-dbus:rust confine-24:rust sandbox-noble:rust web:web web-e2e:web python:python
python-cas:python_cas harnesses:harnesses presence-e2e:presence server:server
remote-proto-fuzz:remote_proto'
known='detect docs workflows source lint'
for pair in $heavy; do
  job="${pair%%:*}"
  known+=" $job"
  case " ${OS_FAMILIES:-} ${INFORMATIONAL:-} " in *" $job "*) continue ;; esac
  if [ "$code" = true ] && [ "$heavy_run" = true ] && [ "$(output "${pair#*:}")" = true ]; then want=success; else want=skipped; fi
  got="$(result "$job")"
  if [ "$got" != "$want" ]; then fail "$job: $got, expected $want"; fi
done

# A job not listed here: success, or skipped only on the fast path.
while IFS= read -r job; do
  case " $known " in *" $job "*) continue ;; esac
  got="$(result "$job")"
  if [ "$got" = success ] || { [ "$got" = skipped ] && { [ "$fast" = true ] || [ "$light" = true ]; }; }; then continue; fi
  fail "$job: $got"
done < <(jq -r 'keys[]' <<< "$needs")

if [ "$failed" = 1 ]; then exit 1; fi
if [ "$fast" = true ]; then
  echo "All required checks passed; the build and test jobs were skipped: documentation only, on a base that passed CI."
elif [ "$light" = true ]; then
  echo "Draft pull request: detect, lint, docs and the source check passed; the build and test jobs run once it is marked ready for review."
else
  echo "All required checks passed or were not applicable."
fi

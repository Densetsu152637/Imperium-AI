#!/usr/bin/env bash
# check.sh <results.json> <item>: print one self-test item and pass/fail on its "pass" field.
set -uo pipefail
results="$1"; item="$2"
if [[ ! -s "$results" ]]; then
  echo "FAIL $item: no results file ($results); the app never reported (see the run step and logs)"
  exit 1
fi
stage=$(jq -r '.stage // "unknown"' "$results")
if [[ "$stage" != "complete" ]]; then
  echo "FAIL $item: results stage is '$stage' (core started but the page never completed the self-test)"
  jq . "$results"
  exit 1
fi
jq ".${item}" "$results"
if [[ "$(jq -r ".${item}.pass" "$results")" == "true" ]]; then
  echo "PASS $item"
else
  echo "FAIL $item"
  exit 1
fi

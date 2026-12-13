#!/usr/bin/env bash
# summary.sh <platform>: step-summary table of (a)-(f) and the job's wall-clock CI minutes.
set -uo pipefail
platform="$1"
r=ci-out/results.json
now=$(date +%s)
mins=$(awk -v s="$PH0_T0" -v e="$now" 'BEGIN { printf "%.1f", (e - s) / 60 }')
{
  echo "### PH/0 $platform"
  echo
  echo "| item | result |"
  echo "| --- | --- |"
  for k in a_render b_command_csp c_wss_pin d_credential e_plugins f_crypto; do
    v=$(jq -r ".${k}.pass // \"missing\"" "$r" 2>/dev/null || echo missing)
    echo "| $k | $v |"
  done
  echo
  echo "Job wall-clock minutes (from the first step): **$mins**"
  echo "Provider: ${PROVIDER:-aws-lc}"
} | tee -a "${GITHUB_STEP_SUMMARY:-/dev/stdout}"
echo "$mins" > ci-out/ci-minutes.txt

#!/usr/bin/env bash
# Shared pin checks for the full supply-chain job and the release-node gate.
set -euo pipefail

bash scripts/ci/check-monty-pin.sh
bash scripts/ci/check-searxng-pin.sh
bash scripts/searxng-spike.sh lock-check
bash scripts/ci/test-searxng-pin.sh
bash scripts/ci/test-check-ratio-pin.sh
bash scripts/ci/check-ratio-pin.sh

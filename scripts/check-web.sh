#!/usr/bin/env bash
# TypeScript/React checks, shared by local development and CI. Run after `pnpm install`.
# The `e2e` task drives the interface in Chromium and WebKit against a fake daemon; it needs the
# browsers (`pnpm --filter @imperium/desktop exec playwright install --with-deps chromium webkit`,
# which the `web` job runs) and is skipped with SKIP_E2E=1 where they are not installed.
set -euo pipefail

# The paradigm lint (eslint.config.mjs) spans every TypeScript and JavaScript package from the
# workspace root, so it runs once here and not per package.
pnpm run lint

for task in typecheck test build; do
  pnpm -r --if-present run "$task"
done

if [ "${SKIP_E2E:-}" != "1" ]; then
  pnpm -r --if-present run e2e
fi

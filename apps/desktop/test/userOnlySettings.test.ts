// Which settings go through the app's own connection (src/settings/userOnlySettings.ts). Run with
// `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { userOnlySetting } from "../src/settings/userOnlySettings.ts";

test("the phone, API and terminal settings are the user's own; others are not", () => {
  for (const key of ["phone.bind", "api.openai_compatible.enabled", "api.openai_compatible.expose", "terminal.shell", "terminal", "runtime.llamacpp.custom_path", "mcp.trusted_projects", "permissions.mode", "isolation.tier", "extensions.plugin_dirs", "web.allow_domains", "github.autofix.push", "limits.mode", "limits.commands.memory_mb", "hardware.ram_mb", "worktrees.location", "worktrees.custom_path", "sessions.worktree_dir"]) {
    assert.equal(userOnlySetting(key), true, key);
  }
  for (const key of ["phonebook", "apis.x", "pets.fidget", "terminals.x", "models.default", "runtimes.x", "mcp.servers", "web.allow_domainsx", "extensions.lazy", "limitsx", "hardware.vram_mb", "worktreesx", "sessions.worktree_dirs", "sessions.idle_days", ""]) {
    assert.equal(userOnlySetting(key), false, key);
  }
});

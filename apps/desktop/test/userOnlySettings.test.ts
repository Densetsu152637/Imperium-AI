// Which settings go through the app's own connection (src/settings/userOnlySettings.ts). Run with
// `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { userOnlySetting } from "../src/settings/userOnlySettings.ts";

test("the phone, API and terminal settings are the user's own; others are not", () => {
  for (const key of ["phone.bind", "api.openai_compatible.enabled", "api.openai_compatible.expose", "terminal.shell", "terminal", "runtime.llamacpp.custom_path", "mcp.trusted_projects", "permissions.mode", "isolation.tier", "extensions.plugin_dirs", "web.allow_domains", "github.autofix.push", "limits.mode", "limits.commands.memory_mb", "hardware.ram_mb", "hardware.vram_mb", "hooks", "mcp", "mcp.servers", "web.search", "browser.cookies", "extensions.lazy", "models.local.enabled", "daemon.port", "harness.select", "voice.local.binary", "voice.local.extra_args", "github.session_gh"]) {
    assert.equal(userOnlySetting(key), true, key);
  }
  for (const key of ["phonebook", "apis.x", "pets.fidget", "terminals.x", "models.default", "runtimes.x", "web.allow_domainsx", "extensionsx", "limitsx", "hardwarex", "models.localx", "agents.max_steps", "github.autofix.enabled", "voice.local.model", ""]) {
    assert.equal(userOnlySetting(key), false, key);
  }
});

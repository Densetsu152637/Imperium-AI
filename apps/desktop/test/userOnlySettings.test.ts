// Which settings go through the app's own connection (src/settings/userOnlySettings.ts). Run with
// `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { userOnlySetting } from "../src/settings/userOnlySettings.ts";

test("every setting is the user's own unless it is named as one an agent may set", () => {
  for (const key of ["phone.bind", "api.openai_compatible.enabled", "terminal.shell", "terminal", "runtime.llamacpp.custom_path", "mcp.trusted_projects", "permissions.mode", "isolation.tier", "extensions.plugin_dirs", "web", "web.search", "web.local.engines", "web.allow_domains", "github.autofix.push", "limits.mode", "limits.commands.memory_mb", "hardware.ram_mb", "hooks", "mcp.servers", "browser.cookies", "models.local.enabled", "daemon.port", "harness.select", "voice.local.binary", "github.session_gh", "workspaces.root", "sessions.worktree_dir", "models.default", "models.folders", "agents.max_steps", "github.autofix.enabled", "workflow.enforce", "memory.write.global", "resume.mode", "something.new", "Pets.fidget", "pets.fidget ", "pets", ""]) {
    assert.equal(userOnlySetting(key), true, key);
  }
  for (const key of ["pets.fidget", "pets.pet", "models.effort", "policy.personality", "voice.local.model", "github.automerge.default_method", "context.auto_compact_at"]) {
    assert.equal(userOnlySetting(key), false, key);
  }
});

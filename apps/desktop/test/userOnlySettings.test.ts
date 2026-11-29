// Which settings go through the app's own connection (src/settings/userOnlySettings.ts). Run with
// `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { userOnlySetting } from "../src/settings/userOnlySettings.ts";

test("the phone, API and terminal settings are the user's own; others are not", () => {
  for (const key of ["phone.bind", "api.openai_compatible.enabled", "api.openai_compatible.expose", "terminal.shell", "terminal", "permissions.mode", "isolation.tier", "extensions.plugin_dirs", "web.allow_domains", "github.autofix.push"]) {
    assert.equal(userOnlySetting(key), true, key);
  }
  for (const key of ["phonebook", "apis.x", "pets.fidget", "terminals.x", "models.default", "web.allow_domainsx", "extensions.lazy", ""]) {
    assert.equal(userOnlySetting(key), false, key);
  }
});

// The app window's content security policy (src-tauri/tauri.conf.json): script runs only from the
// app's own files and the trusted mods' paths, never inline or from a string.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const directives = (policy: string): Map<string, string[]> =>
  new Map(
    policy
      .split(";")
      .map((part) => part.trim().split(/\s+/))
      .filter(([name]) => name !== "")
      .map(([name, ...values]) => [name!.toLowerCase(), values.map((value) => value.toLowerCase())]),
  );

test("script-src, or default-src while it is absent, has no unsafe-inline or unsafe-eval", () => {
  const config = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8")) as { app: { security: { csp: string } } };
  const policy = directives(config.app.security.csp);
  const script = policy.get("script-src") ?? policy.get("default-src");
  assert.ok(script, "no directive governs scripts");
  for (const sources of [script, policy.get("script-src-elem") ?? [], policy.get("script-src-attr") ?? []]) {
    assert.ok(!sources.includes("'unsafe-inline'"), sources.join(" "));
    assert.ok(!sources.includes("'unsafe-eval'"), sources.join(" "));
  }
});

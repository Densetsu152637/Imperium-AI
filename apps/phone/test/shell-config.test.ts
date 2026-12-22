import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { test } from "node:test";

// The shell's access control: the page may call the app's own commands and nothing else, under
// the plan's D2 content security policy.

const tauri = new URL("../src-tauri/", import.meta.url);
const read = (path: string) => readFileSync(new URL(path, tauri), "utf8");

const conf = JSON.parse(read("tauri.conf.json")) as {
  identifier: string;
  productName: string;
  app: { security: { csp: string } };
};
const capability = JSON.parse(read("capabilities/default.json")) as { permissions: string[] };

test("the app identifier and product name are the plan's", () => {
  assert.equal(conf.identifier, "io.github.densetsu152637.imperium.phone");
  assert.equal(conf.productName, "Imperium");
  const gradle = readFileSync(new URL("gen/android/app/build.gradle.kts", tauri), "utf8");
  assert.ok(gradle.includes(`applicationId = "${conf.identifier}"`));
});

test("the CSP allows no network origin", () => {
  assert.equal(
    conf.app.security.csp,
    "default-src 'self'; connect-src ipc: http://ipc.localhost; img-src 'self' data:; media-src 'self' data:",
  );
});

test("the commands in build.rs, lib.rs and the capability are the same list", () => {
  const listed = /commands\(&\[([^\]]*)\]\)/.exec(read("build.rs"));
  assert.ok(listed, "build.rs lists no commands");
  const built = [...listed[1]!.matchAll(/"(\w+)"/g)].map((m) => m[1]!).sort();
  const handler = /generate_handler!\[([^\]]*)\]/.exec(read("src/lib.rs"));
  assert.ok(handler, "lib.rs registers no handler");
  const registered = handler[1]!.split(",").map((s) => s.trim()).filter(Boolean).sort();
  const granted = capability.permissions.map((p) => p.replace(/^allow-/, "").replaceAll("-", "_")).sort();
  assert.deepEqual(registered, built);
  assert.deepEqual(granted, built);
  assert.ok(capability.permissions.every((p) => p.startsWith("allow-")), "only the app's own commands");
});

test("no fs, shell, http or dialog plugin is used", () => {
  const forbidden = /plugin-(fs|shell|http|dialog)\b|core:(webview|window)/;
  assert.doesNotMatch(read("Cargo.toml"), forbidden);
  for (const file of readdirSync(new URL("capabilities/", tauri))) {
    assert.doesNotMatch(read(`capabilities/${file}`), forbidden, file);
  }
  const pkg = readFileSync(new URL("../package.json", import.meta.url), "utf8");
  assert.doesNotMatch(pkg, forbidden);
});

test("the iOS smoke script waits for the ready line in the app's unified log", () => {
  // Tauri on iOS redirects stderr to os_log under the bundle id, so simctl's output files miss it.
  const smoke = readFileSync(new URL("ci/ios-smoke.sh", import.meta.url), "utf8");
  assert.ok(smoke.includes(`app_id=${conf.identifier}`));
  assert.match(smoke, /log show [\s\S]*?--predicate "subsystem == \\"\$app_id\\""/);
  assert.match(smoke, /grep -q "\$ready" "\$out\/ios-oslog\.txt"/);
});

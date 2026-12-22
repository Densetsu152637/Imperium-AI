import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { test } from "node:test";

// The web view must not reach the network: the native side owns every connection (plan D2). This
// reads the policy the build puts in the app and works out what each fetch directive allows, the
// ones the policy leaves to `default-src` included, so no directive opens a way out unnoticed.

const tauri = new URL("../src-tauri/", import.meta.url);
const conf = JSON.parse(readFileSync(new URL("tauri.conf.json", tauri), "utf8")) as { app: { security: Record<string, unknown> } };
const policy = String(conf.app.security.csp);

const directives = new Map(
  policy
    .split(";")
    .map((part) => part.trim().split(/\s+/))
    .map(([name = "", ...sources]) => [name.toLowerCase(), sources] as const),
);

/** Every fetch directive, with the ones that stand in for it when it is not set, in order. */
const FALLBACKS: Record<string, string[]> = {
  "child-src": [],
  "connect-src": [],
  "default-src": [],
  "fenced-frame-src": ["frame-src", "child-src"],
  "font-src": [],
  "frame-src": ["child-src"],
  "img-src": [],
  "manifest-src": [],
  "media-src": [],
  "object-src": [],
  "prefetch-src": [],
  "script-src": [],
  "script-src-attr": ["script-src"],
  "script-src-elem": ["script-src"],
  "style-src": [],
  "style-src-attr": ["style-src"],
  "style-src-elem": ["style-src"],
  "worker-src": ["child-src", "script-src"],
};

const effective = Object.fromEntries(
  Object.entries(FALLBACKS).map(([name, fallbacks]) => {
    const source = [name, ...fallbacks, "default-src"].find((candidate) => directives.has(candidate));
    return [name, source === undefined ? "anything" : directives.get(source)!.join(" ")];
  }),
);

test("what every fetch directive allows", () => {
  assert.deepEqual(effective, {
    "child-src": "'self'",
    "connect-src": "ipc: http://ipc.localhost",
    "default-src": "'self'",
    "fenced-frame-src": "'self'",
    "font-src": "'self'",
    "frame-src": "'self'",
    "img-src": "'self' data:",
    "manifest-src": "'self'",
    "media-src": "'self' data:",
    "object-src": "'self'",
    "prefetch-src": "'self'",
    "script-src": "'self'",
    "script-src-attr": "'self'",
    "script-src-elem": "'self'",
    "style-src": "'self'",
    "style-src-attr": "'self'",
    "style-src-elem": "'self'",
    "worker-src": "'self'",
  });
});

test("no directive allows a network origin", () => {
  // The app's own page, the bridge to the native side and inline data are not the network.
  const local = new Set(["'self'", "data:", "ipc:", "http://ipc.localhost"]);
  for (const [name, sources] of directives) {
    for (const source of sources) assert.ok(local.has(source), `${name} ${source}`);
  }
});

test("nothing else changes the built policy", () => {
  assert.deepEqual(Object.keys(conf.app.security), ["csp"], "no development policy and no switched-off protection");
  // Tauri merges `tauri.<platform>.conf.json` over the configuration.
  const configurations = readdirSync(tauri).filter((file) => /^(tauri\..*conf\.json5?|Tauri.*\.toml)$/.test(file));
  assert.deepEqual(configurations, ["tauri.conf.json"]);
  assert.ok(existsSync(new URL("../index.html", import.meta.url)));
  assert.doesNotMatch(readFileSync(new URL("../index.html", import.meta.url), "utf8"), /http-equiv/i);
});

// What the local search card says (src/settings/localSearch.ts). Run with `pnpm test` (node's test
// runner); e2e/local-search.spec.ts looks at the card itself.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { LocalSearchJob, LocalSearchOffer, LocalSearchStatusResult } from "@imperium/protocol";

import { STATE_BADGES, approval, cardState, downloadMib, pausedEngines, pausedText } from "../src/settings/localSearch.ts";

const OLD = "a".repeat(40);
const PINNED = "b".repeat(40);

const offer: LocalSearchOffer = {
  commit: PINNED,
  downloads: [
    { what: "uv", from: "github.com", approx_mib: 20, sha256: "00ff" },
    { what: "SearXNG source", from: "api.github.com", approx_mib: 10, sha256: "11ee" },
  ],
  disk_mib: 90,
  destination: "/data/runtimes/searxng",
  ignored_environment: [],
};

const job = (state: LocalSearchJob["state"]): LocalSearchJob => ({ action: "install", commit: PINNED, state, step: "Installing the locked packages", log: [], message: null });

const status = (change: Partial<LocalSearchStatusResult> = {}): LocalSearchStatusResult => ({
  state: "stopped",
  selected: true,
  commit: PINNED,
  previous: null,
  pinned: PINNED,
  update_available: false,
  offer: null,
  job: null,
  engines: [
    { name: "duckduckgo", enabled: true, suspended: null, suspended_until_ms: null },
    { name: "google", enabled: true, suspended: null, suspended_until_ms: null },
    { name: "currency", enabled: false, suspended: null, suspended_until_ms: null },
  ],
  problem: null,
  licence: "AGPL-3.0",
  source: "https://github.com/searxng/searxng",
  ...change,
});

const walled = (enabled: boolean): LocalSearchStatusResult["engines"] => [
  { name: "duckduckgo", enabled: true, suspended: null, suspended_until_ms: null },
  { name: "google", enabled, suspended: "captcha", suspended_until_ms: Date.UTC(2030, 0, 2, 12) },
];

test("each status has its state on the card, and each state its words", () => {
  const cases: [Partial<LocalSearchStatusResult>, string][] = [
    [{ state: "not_installed", commit: null, offer }, "not-installed"],
    [{ state: "not_installed", commit: null, offer, job: job("failed") }, "not-installed"],
    [{ state: "not_installed", commit: null, offer, selected: false }, "unused"],
    [{ state: "not_installed", commit: null, offer, job: job("running") }, "installing"],
    [{ state: "running" }, "running"],
    [{ state: "running", engines: walled(true) }, "paused"],
    [{ state: "running", engines: walled(false) }, "running"],
    [{ state: "stopped" }, "stopped"],
    [{ state: "starting" }, "starting"],
    [{ state: "failed", problem: "it exited with code 3", engines: walled(true) }, "failed"],
  ];
  for (const [change, expected] of cases) {
    const state = cardState(status(change));
    assert.equal(state, expected, JSON.stringify(change));
    assert.ok(STATE_BADGES[state].text);
  }
});

test("a paused engine says why and until when, only while it is on", () => {
  const [google] = pausedEngines(status({ engines: walled(true) }));
  assert.match(pausedText(google, "en-GB"), /^google is paused until 2 Jan 2030.*: it asked for a CAPTCHA\.$/);
  assert.deepEqual(pausedEngines(status({ engines: walled(false) })), []);
  assert.equal(pausedText(status().engines[0]), "");
});

test("the approval names exactly the commit that is shown, as an install or an update", () => {
  assert.equal(downloadMib(offer), 30);
  assert.deepEqual(approval(status({ commit: null }), offer), { method: "local_search.install", params: { commit: PINNED } });
  assert.deepEqual(approval(status({ commit: OLD, update_available: true }), offer), { method: "local_search.update", params: { commit: PINNED } });
});

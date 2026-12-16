// The model downloads card in the window's corner (src/models/downloads): which downloads it
// stacks and for how long, the 10 seconds a failed one stays only counted while it can be seen,
// its words (bytes, speed, time left), its live summary, and where the corner stack sits so it
// does not cover the composer's send button.

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

import {
  ENDED_SHOWN_MS,
  FAILED_SEEN_MS,
  MAX_TICK_CREDIT_MS,
  applyJob,
  cornerBottom,
  dismiss,
  etaOf,
  etaText,
  liveSummary,
  needsClock,
  speedOf,
  statusText,
  tick,
  type TrayRow,
} from "../src/models/downloads/trayRows.ts";

import { appSource } from "./appSource.ts";

const src = (path: string) => readFileSync(new URL(`../src/${path}`, import.meta.url), "utf8");

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;

const job = (id: string, state: string, done = 0, over: Record<string, unknown> = {}) =>
  ({ job_id: id, repo: "org/m-GGUF", variant: "Q4_K_M", state, done_bytes: done, total_bytes: 4 * GIB, message: null, ...over }) as never;

const ids = (rows: TrayRow[]) => rows.map((row) => row.job.job_id);

test("downloads stack in one card, each report replacing its own row", () => {
  let rows: TrayRow[] = [];
  rows = applyJob(rows, job("a", "running"), 0);
  rows = applyJob(rows, job("b", "running", 0, { variant: "Q8_0" }), 0);
  rows = applyJob(rows, job("a", "running", GIB), 1000);
  assert.deepEqual(ids(rows), ["a", "b"]);
  assert.equal(rows[0].job.done_bytes, GIB);
  assert.equal(liveSummary(rows), "org/m-GGUF Q4_K_M downloading; org/m-GGUF Q8_0 downloading");
});

test("on connecting only running downloads are listed; a live report adds even an ended one", () => {
  let rows = applyJob([], job("old", "done"), 0, true);
  rows = applyJob(rows, job("oldfail", "failed"), 0, true);
  assert.deepEqual(ids(rows), []);
  rows = applyJob(rows, job("run", "running"), 0, true);
  rows = applyJob(rows, job("quick", "failed", 0, { message: "gated" }), 0);
  assert.deepEqual(ids(rows), ["run", "quick"]);
});

test("a finished or cancelled download says so for a moment, then goes; the card hides with no rows", () => {
  let rows = applyJob([], job("a", "running"), 0);
  rows = applyJob(rows, job("b", "running"), 0);
  assert.equal(needsClock(rows), false, "running rows need no clock");
  rows = applyJob(rows, job("a", "done", 4 * GIB), 5000);
  rows = applyJob(rows, job("b", "cancelled", GIB), 5000);
  assert.equal(statusText(rows[0]), "Downloaded");
  assert.equal(statusText(rows[1]), "Cancelled");
  assert.equal(needsClock(rows), true);
  rows = tick(rows, 5000 + ENDED_SHOWN_MS - 1, 500, true);
  assert.deepEqual(ids(rows), ["a", "b"]);
  rows = tick(rows, 5000 + ENDED_SHOWN_MS, 500, false);
  assert.deepEqual(ids(rows), [], "gone whether or not it was seen");
});

test("a failed download stays until it has been seen for 10 seconds: hidden, unfocused or off-screen time does not count", () => {
  let rows = applyJob([], job("f", "failed", 0, { message: "disk full" }), 0);
  assert.equal(statusText(rows[0]), "Failed: disk full");
  // A minute in the background counts nothing.
  for (let t = 500; t <= 60_000; t += 500) rows = tick(rows, t, 500, false);
  assert.deepEqual(ids(rows), ["f"]);
  assert.equal(rows[0].seenMs, 0);
  // 9.5 s seen, a pause, then the last half second.
  for (let t = 60_500; t <= 69_500; t += 500) rows = tick(rows, t, 500, true);
  assert.equal(rows[0].seenMs, 9_500);
  rows = tick(rows, 80_000, 10_000, false);
  assert.deepEqual(ids(rows), ["f"], "paused while not seen");
  rows = tick(rows, 80_500, 500, true);
  assert.equal(FAILED_SEEN_MS, 10_000);
  assert.deepEqual(ids(rows), [], "gone at 10 s seen");
});

test("a failed download can be dismissed at once; another report does not reset its seen time", () => {
  let rows = applyJob([], job("f", "failed"), 0);
  for (const at of [1000, 2000, 3000, 4000]) rows = tick(rows, at, 1000, true);
  rows = applyJob(rows, job("f", "failed"), 4500);
  assert.equal(rows[0].seenMs, 4000);
  assert.deepEqual(ids(dismiss(rows, "f")), []);
});

test("speed and time left come from the recent readings, once there is a second of them", () => {
  let rows = applyJob([], job("a", "running", 0), 0);
  assert.equal(speedOf(rows[0]), null);
  rows = applyJob(rows, job("a", "running", 100 * MIB), 2000);
  assert.equal(speedOf(rows[0]), 50 * MIB);
  assert.ok(Math.abs((etaOf(rows[0]) ?? 0) - (4 * GIB - 100 * MIB) / (50 * MIB)) < 1e-6);
  assert.equal(statusText(rows[0]), `2% · 100 MiB of 4.0 GiB · 50.0 MiB/s · ${etaText((4 * GIB - 100 * MIB) / (50 * MIB))}`);
  assert.equal(etaText(40), "about 40 s left");
  assert.equal(etaText(185), "about 3 min left");
  assert.equal(etaText(3900), "about 1 h 5 min left");
});

test("the corner stack rises above the composer's send button only when it would cover it", () => {
  const viewport = { width: 1200, height: 800 };
  // The send button at the bottom right (one column): the stack sits above it.
  assert.equal(cornerBottom({ left: 1120, right: 1160, top: 740, bottom: 772 }, viewport, 380, 16), 800 - 740 + 16);
  // In the middle column, clear of the stack: the usual margin.
  assert.equal(cornerBottom({ left: 600, right: 640, top: 740, bottom: 772 }, viewport, 380, 16), 16);
  assert.equal(cornerBottom(null, viewport, 380, 16), 16);
});

test("the card is mounted in the main window's corner stack, labelled, with Cancel and Dismiss buttons", () => {
  const app = appSource();
  assert.match(app, /<FailureToasts toasts=\{failureToasts\} onDismiss=\{dismissFailureToast\}>\s*\{\/\*[^*]*\*\/\}\s*\{!isDetached && <DownloadTray client=\{client\} \/>\}/);
  const tray = src("models/downloads/DownloadTray.tsx");
  assert.match(tray, /aria-label="Model downloads"/);
  assert.match(tray, /label=\{`Cancel download of \$\{label\}`\}/);
  assert.match(tray, /label=\{`Dismiss the failed download of \$\{label\}`\}/);
  assert.match(tray, /aria-live="polite">\s*\{liveSummary\(rows\)\}/);
  assert.match(tray, /document\.visibilityState === "visible" && document\.hasFocus\(\) && onScreen\.current/);
  assert.match(src("models/downloads/downloadTray.css"), /prefers-reduced-motion: reduce/);
  // The model browser no longer lists other downloads itself.
  for (const name of readdirSync(new URL("../src/models/browser/", import.meta.url)).filter((file) => /\.tsx?$/.test(file))) {
    assert.doesNotMatch(src(`models/browser/${name}`), /DownloadList|model-browser-downloads/);
  }
});

test("a sleep or a long pause between ticks is not counted as time the failed row was seen", () => {
  let rows: TrayRow[] = applyJob([], job("f", "failed"), 0);
  // One tick after a 30-minute sleep, with the window focused at that moment.
  rows = tick(rows, 1_800_000, 1_800_000, true);
  assert.equal(rows.length, 1, "still listed");
  assert.equal(rows[0].seenMs, MAX_TICK_CREDIT_MS);
});

test("the connect-time snapshot never turns an ended row back into a running one", () => {
  let rows: TrayRow[] = applyJob([], job("d", "running", 10), 0);
  rows = applyJob(rows, job("d", "done", 100), 100);
  const after = applyJob(rows, job("d", "running", 50), 200, true);
  assert.equal(after, rows, "the older snapshot is ignored");
  assert.equal(after[0].job.state, "done");
});

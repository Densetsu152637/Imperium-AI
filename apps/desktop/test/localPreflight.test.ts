// What the Local models page says of a model the installed llama.cpp cannot run and of expert offload.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { defaultOffer, expertsNote } from "../src/models/local/overview.ts";

const overview = readFileSync(new URL("../src/models/local/LocalOverview.tsx", import.meta.url), "utf8");

test("the fit names the layers whose experts stay in RAM, for no other placement", () => {
  assert.equal(expertsNote({ cpu_moe_layers: 12, cpu_lane: false }), " · experts of 12 layers in RAM");
  assert.equal(expertsNote({ cpu_moe_layers: 1, cpu_lane: false }), " · experts of 1 layer in RAM");
  assert.equal(expertsNote({ cpu_lane: false }), "");
  assert.equal(expertsNote({ cpu_moe_layers: 12, cpu_lane: true }), "");
});

test("a model llama.cpp is too old for is never offered as the default", () => {
  const found = { id: "qwen4", enabled: false, problem: "needs llama.cpp b12969", loaded: false, placement: "gpu" };
  const listing = { default_model: null, local_enabled: true, models: [found] } as unknown as Parameters<typeof defaultOffer>[0];
  assert.equal(defaultOffer(listing, false), null);
});

test("the page shows why the default model was cleared", () => {
  assert.match(overview, /listing\.default_notice && <Notice tone="warn">\{listing\.default_notice\}/);
});

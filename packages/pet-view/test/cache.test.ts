import assert from "node:assert/strict";
import test from "node:test";
import { StripCache } from "../src/index.ts";

test("entries are keyed by pet and animation", () => {
  const cache = new StripCache<number>(8);
  cache.set("a", "idle", 1);
  cache.set("a", "run", 2);
  cache.set("b", "idle", 3);
  assert.equal(cache.get("a", "idle"), 1);
  assert.equal(cache.get("a", "run"), 2);
  assert.equal(cache.get("b", "idle"), 3);
  assert.equal(cache.get("b", "run"), undefined);
});

test("keys cannot collide across separators", () => {
  const cache = new StripCache<number>(8);
  cache.set("a:b", "c", 1);
  cache.set("a", "b:c", 2);
  assert.equal(cache.get("a:b", "c"), 1);
  assert.equal(cache.get("a", "b:c"), 2);
});

test("the least recently used entry is evicted past the bound", () => {
  const cache = new StripCache<number>(2);
  cache.set("p", "one", 1);
  cache.set("p", "two", 2);
  cache.get("p", "one"); // one is now newer than two
  cache.set("p", "three", 3);
  assert.equal(cache.size, 2);
  assert.equal(cache.has("p", "two"), false);
  assert.equal(cache.get("p", "one"), 1);
  assert.equal(cache.get("p", "three"), 3);
});

test("overwriting does not grow the cache, and a bound below 1 holds one entry", () => {
  const cache = new StripCache<number>(0);
  cache.set("p", "a", 1);
  cache.set("p", "a", 2);
  assert.equal(cache.size, 1);
  cache.set("p", "b", 3);
  assert.equal(cache.size, 1);
  assert.equal(cache.get("p", "b"), 3);
});

test("deletePet drops only that pet's strips", () => {
  const cache = new StripCache<number>(8);
  cache.set("a", "idle", 1);
  cache.set("a", "run", 2);
  cache.set("b", "idle", 3);
  cache.deletePet("a");
  assert.equal(cache.size, 1);
  assert.equal(cache.get("b", "idle"), 3);
});

test("overwriting an entry makes it the most recently used", () => {
  const cache = new StripCache<number>(2);
  cache.set("p", "one", 1);
  cache.set("p", "two", 2);
  cache.set("p", "one", 11);
  cache.set("p", "three", 3);
  assert.equal(cache.has("p", "two"), false);
  assert.equal(cache.get("p", "one"), 11);
});

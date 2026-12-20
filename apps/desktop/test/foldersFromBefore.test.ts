// The one-time move to environments adopts only folders the user opened here before environments
// (src/app/foldersFromBefore.ts); session folders are never an input (F-04).

import assert from "node:assert/strict";
import { test } from "node:test";

import { foldersFromBefore } from "../src/app/foldersFromBefore.ts";

test("only the layout's own folders and project are adopted, once each", () => {
  assert.deepEqual(foldersFromBefore({ folders: ["D:/work/site", "D:/work/api"], project: "D:/work/site" }), ["D:/work/site", "D:/work/api"]);
  assert.deepEqual(foldersFromBefore({ folders: [], project: "D:/work/api" }), ["D:/work/api"]);
});

test("a fresh window adopts nothing, whatever sessions the daemon lists", () => {
  // A fresh layout (new browser profile, cleared storage) has no folders from before.
  assert.deepEqual(foldersFromBefore({ folders: [], project: null }), []);
  // The function takes no session list at all: the folders the walk saw become environments only if the user opened them here.
  assert.equal(foldersFromBefore.length, 1);
});

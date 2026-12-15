// The preview's parse worker for the Node tests (test/markdownPreview.test.ts): the same parse as
// src/editor/preview/worker.ts, over a worker thread's port instead of a browser worker's.

import { parentPort } from "node:worker_threads";

import { parseMarkdown } from "../../src/editor/preview/parse.ts";

parentPort!.on("message", ({ id, source, prefix }: { id: number; source: string; prefix: string }) => {
  let result;
  try {
    result = parseMarkdown(source, prefix);
  } catch (failure) {
    result = { kind: "too-complex", reason: String(failure) };
  }
  parentPort!.postMessage({ id, result });
});

// viewTransition (src/motion.ts): a change of view goes through the View Transitions API when the
// web view has it and motion is allowed, and otherwise simply happens. Run with `pnpm test`.

import assert from "node:assert/strict";
import { afterEach, test } from "node:test";

import { canTransition, motionReduced, viewTransition } from "../src/motion.ts";

type Fake = { classes: string[]; visibilityState: string; startViewTransition?: (update: () => void) => void; reducedByOs: boolean };
const globals = globalThis as unknown as { document?: unknown; matchMedia?: unknown };

/** A document and matchMedia with just what motion.ts reads; `started` counts the transitions begun. */
function page(fake: Partial<Fake> & { api?: boolean }): { started: () => number } {
  let started = 0;
  globals.document = {
    documentElement: { classList: { contains: (name: string) => (fake.classes ?? []).includes(name) } },
    visibilityState: fake.visibilityState ?? "visible",
    ...(fake.api === false
      ? {}
      : {
          startViewTransition: (update: () => void) => {
            started += 1;
            update();
          },
        }),
  };
  globals.matchMedia = (query: string) => ({ matches: query === "(prefers-reduced-motion: reduce)" && (fake.reducedByOs ?? false) });
  return { started: () => started };
}

afterEach(() => {
  delete globals.document;
  delete globals.matchMedia;
});

test("with no document (a render test, a server) the update runs at once", () => {
  let ran = 0;
  viewTransition(() => (ran += 1));
  assert.equal(ran, 1);
  assert.equal(canTransition(), false);
  assert.equal(motionReduced(), true);
});

test("the update runs inside a view transition where the web view has the API", () => {
  const fake = page({});
  let ran = 0;
  viewTransition(() => (ran += 1));
  assert.deepEqual([ran, fake.started()], [1, 1]);
});

test("a web view without the API changes the view at once", () => {
  const fake = page({ api: false });
  let ran = 0;
  viewTransition(() => (ran += 1));
  assert.deepEqual([ran, fake.started()], [1, 0]);
});

test("reduced motion, from the setting or the operating system, starts no transition", () => {
  for (const reduced of [{ classes: ["reduce-motion"] }, { reducedByOs: true }]) {
    const fake = page(reduced);
    let ran = 0;
    assert.equal(motionReduced(), true);
    viewTransition(() => (ran += 1));
    assert.deepEqual([ran, fake.started()], [1, 0]);
  }
});

test("a hidden page starts no transition: there is nothing to see, and the update must not wait for a frame", () => {
  const fake = page({ visibilityState: "hidden" });
  let ran = 0;
  viewTransition(() => (ran += 1));
  assert.deepEqual([ran, fake.started()], [1, 0]);
});

test("a transition skipped by a newer one rejects its ready promise, and that rejection is handled", async () => {
  const rejections: unknown[] = [];
  const onRejection = (reason: unknown) => void rejections.push(reason);
  process.on("unhandledRejection", onRejection);
  try {
    let ran = 0;
    // As the browser does for the first of two transitions started in one task.
    globals.document = {
      documentElement: { classList: { contains: () => false } },
      visibilityState: "visible",
      startViewTransition: (update: () => void) => {
        update();
        return { ready: Promise.reject(new DOMException("Transition was skipped", "AbortError")) };
      },
    };
    globals.matchMedia = () => ({ matches: false });
    viewTransition(() => (ran += 1));
    viewTransition(() => (ran += 1));
    // Long enough for Node to report a rejection nobody handled.
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.equal(ran, 2);
    assert.deepEqual(rejections, []);
  } finally {
    process.off("unhandledRejection", onRejection);
  }
});

test("a web view whose startViewTransition returns nothing is still served", () => {
  const fake = page({});
  let ran = 0;
  assert.doesNotThrow(() => viewTransition(() => (ran += 1)));
  assert.deepEqual([ran, fake.started()], [1, 1]);
});

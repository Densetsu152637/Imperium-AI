// Three scrolls that following must read correctly: a short drag of the scroll bar, a wheel turn
// that cannot move the transcript, and content that grows above the view.

import type { Locator, Page } from "@playwright/test";

import type { FakeDaemon } from "./fake-daemon.ts";
import { expect, test } from "./fixtures.ts";
import { messageBox, openApp, panel } from "./journeys/journey.ts";

test.use({ viewport: { width: 1440, height: 900 }, store: { layout: { environment: "env-demo", session: "s1" } } });

/** Opens the demo session with a turn running, so output can be streamed into it. */
async function startTurn(page: Page, daemon: FakeDaemon) {
  const live = daemon.live("s1");
  await openApp(page);
  const session = panel(page, "Session");
  await messageBox(page).fill("Audit the lexer");
  await session.getByRole("button", { name: "Send" }).click();
  await expect(session.getByRole("button", { name: "Stop" })).toBeVisible();
  const say = (from: number, to: number) => {
    for (let line = from; line <= to; line += 1) live.say(`Finding ${line} of the audit.\n\n`);
  };
  return { live, session, say, transcript: session.locator(".conversation") };
}

/** Pixels between the view and the end of the transcript. */
const fromEnd = (transcript: Locator): Promise<number> =>
  transcript.evaluate((element) => Math.round(element.scrollHeight - element.clientHeight - element.scrollTop));

/** Turns the wheel upwards over `over` and waits until the transcript has been told. */
async function wheelUpOver(page: Page, transcript: Locator, over: Locator): Promise<void> {
  await transcript.evaluate((element) => {
    delete element.dataset.wheeled;
    element.addEventListener("wheel", () => (element.dataset.wheeled = "yes"), { once: true });
  });
  await over.hover();
  await page.mouse.wheel(0, -20);
  await expect(transcript).toHaveAttribute("data-wheeled", "yes");
}

for (const release of ["after", "before"] as const) {
  test(`a short scroll bar drag, released ${release} its scroll event, leaves the end`, async ({ page, daemon }) => {
    const { live, session, say, transcript } = await startTurn(page, daemon);
    say(1, 60);
    await expect(session.getByText("Finding 60 of the audit.")).toBeInViewport();
    await expect.poll(() => fromEnd(transcript)).toBe(0);

    // A press on the element itself is what the scroll bar sends; the drag is 20px, with no wheel,
    // key or touch event.
    await transcript.evaluate(
      (element, when) =>
        new Promise<void>((resolve) => {
          const letGo = () => window.dispatchEvent(new PointerEvent("pointerup"));
          element.addEventListener(
            "scroll",
            () => {
              if (when === "after") letGo();
              resolve();
            },
            { once: true },
          );
          element.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
          element.scrollTop -= 20;
          if (when === "before") letGo();
        }),
      release,
    );
    await expect.poll(() => fromEnd(transcript)).toBe(20);
    live.say("Below the reader.");
    await expect(session.getByText("Below the reader.")).toBeVisible();
    await expect(session.getByText("Below the reader.")).not.toBeInViewport();
    await expect(session.getByRole("button", { name: /Jump to latest/ })).toBeVisible();
  });
}

test("a wheel turn up in a transcript too short to scroll keeps following", async ({ page, daemon }) => {
  await page.setViewportSize({ width: 1440, height: 4000 });
  const { session, say, transcript } = await startTurn(page, daemon);
  say(1, 1);
  await expect(session.getByText("Finding 1 of the audit.")).toBeVisible();
  expect(await transcript.evaluate((element) => element.scrollHeight - element.clientHeight)).toBeLessThanOrEqual(0);

  await wheelUpOver(page, transcript, session.getByText("Finding 1 of the audit."));
  say(2, 200);
  await expect(session.getByText("Finding 200 of the audit.")).toBeInViewport();
});

test("a wheel turn up that an area inside the transcript takes keeps following", async ({ page, daemon }) => {
  const { session, say, transcript } = await startTurn(page, daemon);
  say(1, 60);
  await expect(session.getByText("Finding 60 of the audit.")).toBeInViewport();
  await transcript.evaluate((element) => {
    const area = document.createElement("div");
    area.id = "nested-area";
    area.style.cssText = "flex: none; height: 100px; overflow-y: auto";
    const content = document.createElement("div");
    content.style.height = "400px";
    area.append(content);
    element.append(area);
    area.scrollTop = 200;
  });
  await expect.poll(() => fromEnd(transcript)).toBe(0);

  const area = transcript.locator("#nested-area");
  await wheelUpOver(page, transcript, area);
  await expect.poll(() => area.evaluate((element) => element.scrollTop)).toBeLessThan(200);
  say(61, 90);
  await expect(session.getByText("Finding 90 of the audit.")).toBeInViewport();
});

test("content that grows above the view does not resume following", async ({ page, daemon }) => {
  const { live, session, say, transcript } = await startTurn(page, daemon);
  say(1, 60);
  await expect(session.getByText("Finding 60 of the audit.")).toBeInViewport();
  await expect.poll(() => fromEnd(transcript)).toBe(0);
  await wheelUpOver(page, transcript, session.getByText("Finding 60 of the audit."));
  await expect.poll(() => fromEnd(transcript)).toBe(20);

  // What scroll anchoring does when content above the view grows: the position moves down with it.
  // Anchoring is switched off and done by hand, so both engines take the same single step.
  await transcript.evaluate(
    (element) =>
      new Promise<void>((resolve) => {
        element.style.overflowAnchor = "none";
        const above = document.createElement("div");
        above.style.cssText = "flex: none; height: 300px";
        const top = element.scrollTop;
        const height = element.scrollHeight;
        element.addEventListener("scroll", () => resolve(), { once: true });
        element.prepend(above);
        element.scrollTop = top + (element.scrollHeight - height);
      }),
  );
  live.say("Below the reader.");
  await expect(session.getByText("Below the reader.")).toBeVisible();
  await expect(session.getByText("Below the reader.")).not.toBeInViewport();
});

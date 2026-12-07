// The test fixtures: a fake daemon per test, the Tauri stand-in installed before the app runs,
// and fake terminals wired to the page. Import `test` and `expect` from here, not Playwright.

import { test as base, expect } from "@playwright/test";

import { FakeDaemon } from "./fake-daemon.ts";
import { FakeTerminals } from "./fake-terminals.ts";
import { installTauri } from "./tauri-stand-in.ts";

/**
 * The layout the app opens with: the session and the Preview panel side by side in one column, so
 * a narrow window does not fold the Preview away.
 */
const LAYOUT = {
  arrangement: [
    { id: "left", panels: ["projects", "sessions"] },
    { id: "main", panels: ["session", "preview"] },
  ],
  environment: "env-demo",
  session: "s1",
};

type Fixtures = { daemon: FakeDaemon; terminals: FakeTerminals; app: void };

export const test = base.extend<Fixtures>({
  // eslint-disable-next-line no-empty-pattern
  daemon: async ({}, use) => {
    const daemon = new FakeDaemon();
    await daemon.start();
    await use(daemon);
    await daemon.stop();
  },
  terminals: async ({ page }, use) => {
    const terminals = new FakeTerminals((channel, message) =>
      page.evaluate(([c, m]) => (window as unknown as { __deliver: (c: string, m: unknown) => void }).__deliver(c as string, m), [channel, message]),
    );
    await page.exposeFunction("__fakeTerminal", (command: string, args: Record<string, unknown>) => terminals.handle(command, args));
    await use(terminals);
  },
  // Installs the stand-in; tests that need a daemon or terminals list those fixtures as well.
  app: [
    async ({ page, daemon, terminals }, use) => {
      void terminals;
      // `runtime_user_call` (the app's own connection) goes to the same fake daemon; an error
      // answer is thrown, as the native command rejects with the daemon's message.
      await page.exposeFunction("__fakeUserCall", async (method: string, params: unknown) => {
        const answer = await daemon.dispatch(method, params);
        if ("error" in answer) throw new Error(answer.error.message);
        return answer.result;
      });
      await page.addInitScript(installTauri, { connection: daemon.connection(), store: { layout: LAYOUT } });
      await use();
    },
    { auto: true },
  ],
});

export { expect };

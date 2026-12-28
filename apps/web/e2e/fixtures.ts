import { type Page, test as base, expect } from "@playwright/test";

import { Coordinator, PASSWORD } from "./coordinator.ts";

export { expect };

export const test = base.extend<{
  coordinator: Coordinator;
  /** Whether the coordinator has passkeys, with `localhost` as the relying party. */
  passkeys: boolean;
}>({
  passkeys: [false, { option: true }],
  coordinator: async ({ passkeys }, use, testInfo) => {
    const coordinator = await Coordinator.create({ passkeys });
    await coordinator.start();
    await use(coordinator);
    await coordinator.dispose();
    if (testInfo.status !== testInfo.expectedStatus) {
      await testInfo.attach("coordinator.log", {
        body: coordinator.log,
        contentType: "text/plain",
      });
      console.error(
        `coordinator log of "${testInfo.title}":\n${coordinator.log}`,
      );
    }
  },
  baseURL: async ({ coordinator, passkeys }, use) => {
    await use(passkeys ? coordinator.localUrl : coordinator.url);
  },
  // Chromium on macOS holds a tab's main thread the first time a password
  // field in that tab takes focus, for 1.5 to 28 s on a loaded host and for
  // every tab running at once. The login and setup screens focus their
  // password field as they render, which froze the redirect to `/login` past
  // the 5 s wait of `toHaveURL`. Focusing one here spends the stall before
  // any assertion waits, and a later focus in the tab takes no time.
  page: async ({ page }, use) => {
    await page.setContent('<input type="password" aria-label="Warm-up">');
    await page.getByLabel("Warm-up").focus();
    await use(page);
  },
});

/** The connection status in the shell header. */
export function connection(page: Page) {
  return page.getByRole("status", { name: "Connection" });
}

/** Logs in from the login screen and waits for the shell to connect. */
export async function logIn(page: Page): Promise<void> {
  await page.goto("/");
  await expect(page).toHaveURL(/\/login/);
  await page.getByLabel("Password").fill(PASSWORD);
  await page.getByRole("button", { name: "Log in", exact: true }).click();
  await expect(connection(page)).toHaveText("Connected");
}

/**
 * Whether the page binds `Mod` to Command, read as the app reads it. The
 * device profile sets the reported platform, which can differ from the host
 * that `ControlOrMeta` follows.
 */
export async function isMac(page: Page): Promise<boolean> {
  return page.evaluate(() => {
    const nav = navigator as Navigator & {
      userAgentData?: { platform: string };
    };
    return /mac|iphone|ipad/i.test(nav.userAgentData?.platform ?? nav.platform);
  });
}

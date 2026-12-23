import { type Page, test as base, expect } from "@playwright/test";

import { Coordinator, PASSWORD } from "./coordinator.ts";

export { expect };

export const test = base.extend<{ coordinator: Coordinator }>({
  // eslint-disable-next-line no-empty-pattern
  coordinator: async ({}, use, testInfo) => {
    const coordinator = await Coordinator.create();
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
  baseURL: async ({ coordinator }, use) => {
    await use(coordinator.url);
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
  await page.getByRole("button", { name: "Log in" }).click();
  await expect(connection(page)).toHaveText("Connected");
}

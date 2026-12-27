// The three columns of ADR 0059, details mode, the inspector and its rail,
// and Settings, Appearance.
import type { Page } from "@playwright/test";

import { expect, logIn, test } from "./fixtures.ts";

function stored(page: Page, key: string) {
  return page.evaluate((key) => localStorage.getItem(key), key);
}

function statusLine(page: Page) {
  return page.locator(".status-line");
}

test("the shell has three columns whose headers share one height", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await page.emulateMedia({ colorScheme: "dark" });
  await logIn(page);

  await expect(
    page.getByRole("navigation", { name: "Sessions" }),
  ).toBeVisible();
  await expect(page.getByRole("main")).toBeVisible();
  await expect(
    page.getByRole("complementary", { name: "Inspector", exact: true }),
  ).toBeVisible();

  const headers = await page.locator(".column-header").evaluateAll((elements) =>
    elements.map((element) => {
      const box = element.getBoundingClientRect();
      return [box.top, box.height];
    }),
  );
  expect(headers).toEqual([
    [0, 57],
    [0, 57],
    [0, 57],
  ]);

  const views = page.getByRole("navigation", { name: "Views" });
  await expect(views.getByRole("link", { name: "Chat" })).toHaveAttribute(
    "aria-current",
    "page",
  );
  for (const name of ["Review", "Terminal", "Preview", "Repo", "Agents"])
    await expect(
      views.getByRole("button", { name, exact: true }),
    ).toBeDisabled();
  await expect(statusLine(page)).toContainText("Oxocarbon dark");
});

test("details mode is off by default, and Alt+D turns it on across a reload", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await page.emulateMedia({ colorScheme: "dark" });
  await logIn(page);
  expect(await stored(page, "angelia.details")).toBeNull();
  await expect(statusLine(page)).not.toContainText("details");

  // Browsers on Windows and Linux bind Alt+D to the address bar, so this
  // checks that the page receives the key.
  await page.locator("body").click();
  await page.keyboard.press("Alt+D");
  await expect(statusLine(page)).toContainText(/(Alt\+D|\u2325D) details/);
  expect(await stored(page, "angelia.details")).toBe("true");

  await page.reload();
  await expect(statusLine(page)).toContainText("details");

  await page.getByRole("link", { name: "Settings" }).click();
  const toggle = page.getByRole("switch", { name: "Show details" });
  await expect(toggle).toHaveAttribute("aria-checked", "true");
  await toggle.click();
  await expect(toggle).toHaveAttribute("aria-checked", "false");
  expect(await stored(page, "angelia.details")).toBe("false");
  await expect(statusLine(page)).not.toContainText("details");
});

test("Alt+I hides the inspector to its rail, and a narrow window collapses it first", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await logIn(page);
  const inspector = page.getByRole("complementary", {
    name: "Inspector",
    exact: true,
  });
  const rail = page.getByRole("complementary", { name: "Inspector, hidden" });

  await page.locator("body").click();
  await page.keyboard.press("Alt+I");
  await expect(rail).toBeVisible();
  await expect(inspector).toBeHidden();
  expect(await stored(page, "angelia.inspector")).toBe('"hidden"');

  await page.reload();
  await expect(rail).toBeVisible();
  await rail.getByRole("button", { name: "Show inspector" }).click();
  await expect(inspector).toBeVisible();
  expect(await stored(page, "angelia.inspector")).toBe('"shown"');

  await page.setViewportSize({ width: 1000, height: 720 });
  await expect(rail).toBeVisible();
  await page.keyboard.press("Alt+I");
  await expect(inspector).toBeVisible();
  expect(await stored(page, "angelia.inspector")).toBe('"shown"');
  await inspector.getByRole("button", { name: "Hide inspector" }).click();
  await expect(rail).toBeVisible();

  await page.setViewportSize({ width: 1280, height: 720 });
  await expect(inspector).toBeVisible();
});

test("Settings, Appearance lists its section and switches the palette", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await page.emulateMedia({ colorScheme: "dark" });
  await logIn(page);

  await page.getByRole("link", { name: "Settings" }).click();
  await expect(page).toHaveURL(/\/settings$/);
  const sections = page.getByRole("navigation", { name: "Settings" });
  await expect(
    sections.getByRole("link", { name: "Appearance" }),
  ).toHaveAttribute("aria-current", "page");
  await expect(
    page.getByRole("main").getByRole("heading", { level: 1 }),
  ).toHaveText("Settings");

  const palette = page.getByRole("group", { name: "Palette" });
  await expect(
    palette.getByRole("radio", { name: "Oxocarbon dark" }),
  ).toBeChecked();
  await palette.getByRole("radio", { name: "Angelia light" }).check();
  await expect(page.locator("html")).toHaveAttribute(
    "data-theme",
    "angelia-light",
  );
  await expect(statusLine(page)).toContainText("Angelia light");

  await sections.getByRole("link", { name: "Back to sessions" }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(
    page.getByRole("navigation", { name: "Sessions" }),
  ).toBeVisible();
});

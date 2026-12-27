// The command registry, its palette and its shortcut list, and the token
// themes the appearance commands switch between.
import type { Page } from "@playwright/test";

import { connection, expect, isMac, logIn, test } from "./fixtures.ts";

const nord = {
  id: "e2e-nord",
  name: "E2E Nord",
  scheme: "dark",
  colors: {
    background: "#2e3440",
    layer_1: "#3b4252",
    layer_2: "#434c5e",
    layer_3: "#4c566a",
    border_0: "#3b4252",
    border_1: "#4c566a",
    border_2: "#616e88",
    foreground: "#eceff4",
    muted: "#b8c0ce",
    accent: "#88c0d0",
    on_accent: "#2e3440",
    accent_text: "#a1cdda",
    selection: "#44516b",
    success: "#b6cca4",
    warning: "#ebcb8b",
    danger: "#e3bbbf",
    added: "#394a40",
    removed: "#4b3a44",
    thinking: "#d6c1d2",
    warning_tint: "#474334",
  },
  font: {
    interface: "sans-serif",
    code: "monospace",
    size: 15,
    line_height: 1.4,
  },
};

function rootProperty(page: Page, name: string) {
  return page.evaluate(
    (name) => getComputedStyle(document.documentElement).getPropertyValue(name),
    name,
  );
}

async function runFromPalette(page: Page, query: string, option: string) {
  await page.keyboard.press((await isMac(page)) ? "Meta+K" : "Control+K");
  const input = page.getByRole("combobox", { name: "Command" });
  await expect(input).toBeFocused();
  await input.fill(query);
  await expect(page.getByRole("option").first()).toHaveText(new RegExp(option));
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog", { name: "Commands" })).toBeHidden();
}

test("the shortcut list is generated from the registry", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await logIn(page);
  await page.locator("body").click();
  await page.keyboard.press("?");
  const help = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(help).toBeVisible();

  const mod = (await isMac(page)) ? "\u2318K" : "Ctrl+K";
  const rows = {
    "palette.open": `${mod}Open the command palette`,
    "help.shortcuts": "?Show keyboard shortcuts",
    "theme.next": /^(Alt\+T|\u2325T)Next theme$/,
    "theme.use.oxocarbon-light": "paletteTheme: Oxocarbon light",
    "session.logout": /^(Alt\+Shift\+Q|\u2325\u21e7Q)Log out$/,
    "connection.retry": /^(Alt\+R|\u2325R)Reconnect now$/,
    "sidebar.next": /^(Alt\+J|\u2325J)Next session$/,
    "sidebar.previous": /^(Alt\+K|\u2325K)Previous session$/,
    "sidebar.attention": /^(Alt\+A|\u2325A)Next session that needs you$/,
    "details.toggle": /^(Alt\+D|\u2325D)Turn details on or off$/,
    "inspector.toggle": /^(Alt\+I|\u2325I)Show or hide the inspector$/,
    "task.new": /^(Alt\+N|\u2325N)New task$/,
  };
  for (const [id, text] of Object.entries(rows))
    await expect(help.locator(`tr[data-command="${id}"]`)).toHaveText(text);
  await expect(help.getByRole("table")).toHaveCount(6);
  await expect(help.locator("caption")).toHaveText([
    "General",
    "Appearance",
    "Sidebar",
    "Layout",
    "Tasks",
    "Session",
  ]);

  await page.keyboard.press("Escape");
  await expect(help).toBeHidden();
});

test("plain-key shortcuts stay out of text fields", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await page.goto("/login");
  await page.getByLabel("Password").fill("what?");
  await expect(page.getByLabel("Password")).toHaveValue("what?");
  await expect(
    page.getByRole("dialog", { name: "Keyboard shortcuts" }),
  ).toBeHidden();
});

test("the palette switches the theme, and the choice survives a reload", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await page.emulateMedia({ colorScheme: "dark" });
  await page.goto("/login");
  await expect(page.locator("html")).toHaveAttribute(
    "data-theme",
    "oxocarbon-dark",
  );

  await runFromPalette(page, "theme angelia light", "Theme: Angelia light");
  await expect(page.locator("html")).toHaveAttribute(
    "data-theme",
    "angelia-light",
  );
  expect(await rootProperty(page, "--color-background")).toBe("#f3f5f7");
  expect(await rootProperty(page, "--color-layer_1")).toBe("#ffffff");
  expect(await rootProperty(page, "color-scheme")).toBe("light");

  await page.reload();
  await expect(page.locator("html")).toHaveAttribute(
    "data-theme",
    "angelia-light",
  );
});

test("without a stored choice the light scheme applies Oxocarbon light", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await page.emulateMedia({ colorScheme: "light" });
  await page.goto("/login");
  await expect(page.locator("html")).toHaveAttribute(
    "data-theme",
    "oxocarbon-light",
  );
  expect(await rootProperty(page, "--color-background")).toBe("#f2f2f2");
  expect(await rootProperty(page, "--color-foreground")).toBe("#37474f");
  expect(await rootProperty(page, "color-scheme")).toBe("light");
});

test("Alt+T steps through the twelve built-in themes in order", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await page.emulateMedia({ colorScheme: "dark" });
  await page.goto("/login");
  const order = [
    ["oxocarbon-dark", "#161616"],
    ["oxocarbon-light", "#f2f2f2"],
    ["nord", "#2e3440"],
    ["catppuccin-mocha", "#11111b"],
    ["gruvbox-dark", "#1d2021"],
    ["tokyo-night", "#16161e"],
    ["github-dark", "#0d1117"],
    ["github-light", "#ffffff"],
    ["clay-dark", "#141413"],
    ["clay-light", "#faf9f5"],
    ["angelia-dark", "#0f1215"],
    ["angelia-light", "#f3f5f7"],
  ];
  await page.locator("body").click();
  for (const [index, [id, background]] of order.entries()) {
    if (index > 0) await page.keyboard.press("Alt+T");
    await expect(page.locator("html")).toHaveAttribute("data-theme", id);
    expect(await rootProperty(page, "--color-background")).toBe(background);
  }
  await page.keyboard.press("Alt+T");
  await expect(page.locator("html")).toHaveAttribute(
    "data-theme",
    "oxocarbon-dark",
  );
});

test("the build serves the license notice of each upstream palette", async ({
  page,
}) => {
  for (const notice of [
    "catppuccin",
    "gruvbox",
    "nord",
    "oxocarbon",
    "primer",
    "tokyonight",
  ]) {
    const answer = await page.request.get(`/licenses/palettes/${notice}.txt`);
    expect(answer.ok()).toBe(true);
    expect(await answer.text()).toMatch(/MIT License|Apache License/);
  }
});

test("themes from themes.json join the built-in themes", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  // The file a Nix build adds with `packages.web.withThemes`.
  await page.route("**/themes.json", (route) =>
    route.fulfill({ json: [nord] }),
  );
  await page.goto("/login");
  await runFromPalette(page, "e2e nord", "Theme: E2E Nord");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "e2e-nord");
  expect(await rootProperty(page, "--color-accent")).toBe("#88c0d0");
  expect(await rootProperty(page, "--color-warning_tint")).toBe("#474334");
  expect(await rootProperty(page, "--font-code")).toBe("monospace");
  expect(await rootProperty(page, "--font-size")).toBe("15px");
});

test("the glyph commands are gone and a shortcut logs out", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await page.addInitScript(() =>
    localStorage.setItem("angelia.glyphs", JSON.stringify("nerd")),
  );
  await logIn(page);
  expect(
    await page.evaluate(() => localStorage.getItem("angelia.glyphs")),
  ).toBeNull();

  await page.locator("body").click();
  await page.keyboard.press((await isMac(page)) ? "Meta+K" : "Control+K");
  await page.getByRole("combobox", { name: "Command" }).fill("glyph");
  await expect(page.getByText("No command matches.")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(connection(page)).toHaveText("Connected");

  await page.keyboard.press("Alt+Shift+Q");
  await expect(page).toHaveURL(/\/login$/);
});

test("the default font pair loads from the build under the coordinator's policy", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await page.goto("/login");
  const loaded = await page.evaluate(async () => {
    const faces = await Promise.all([
      document.fonts.load('400 13px "IBM Plex Sans"', "Angelia"),
      document.fonts.load('700 13px "Geist Mono"', "Angelia"),
    ]);
    return faces.flat().map((face) => `${face.family} ${face.status}`);
  });
  expect(loaded).toEqual(["IBM Plex Sans loaded", "Geist Mono loaded"]);
});

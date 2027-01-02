// The session sidebar of ADR 0058, driven by real task changes that a second
// client creates and the fake daemon reports through the coordinator.
import type { Page } from "@playwright/test";

import { FakeDaemon } from "./daemon.ts";
import { connection, expect, logIn, test as base } from "./fixtures.ts";
import { TaskDriver } from "./tasks.ts";

const test = base.extend<{ tasks: TaskDriver; daemon: FakeDaemon }>({
  tasks: async ({ coordinator }, use) => {
    await coordinator.bootstrapOwner();
    const driver = await TaskDriver.connect(coordinator);
    await use(driver);
    driver.close();
  },
  daemon: async ({ coordinator, tasks }, use) => {
    const daemon = await FakeDaemon.enroll(coordinator, "dev-01");
    // It lists no repositories, so each row is named by its repository id.
    daemon.handle("repository/list", () => ({ repositories: [] }));
    await daemon.connect();
    await tasks.reachable(daemon.id);
    await use(daemon);
    daemon.close();
  },
});

function sidebar(page: Page) {
  return page.getByRole("navigation", { name: "Sessions" });
}

test("rows follow task changes live and across a coordinator restart", async ({
  page,
  coordinator,
  tasks,
  daemon,
}) => {
  await logIn(page);
  await expect(sidebar(page)).toContainText("No sessions");

  const task = await tasks.create("angelia", "codex", daemon.id);
  const row = sidebar(page).getByRole("link", { name: /angelia/ });
  await expect(row).toContainText("Created");
  // The agent is secondary text, which details mode adds.
  await expect(row).not.toContainText("codex");
  await page.locator("body").click();
  await page.keyboard.press("Alt+D");
  await expect(row.locator(".task-meta")).toHaveText("codex · Created");
  await expect(row.locator("[data-icon]")).toHaveAttribute("data-icon", "dot");
  await expect(row).toContainText("unread");
  await expect(row.locator(".unread")).toBeVisible();

  await tasks.move(daemon, task, "preparing", "running");
  await expect(row).toContainText("Running");
  await expect(row.locator("[data-icon]")).toHaveAttribute("data-icon", "run");
  await expect(row).not.toHaveAttribute("data-attention");

  const waiting = await tasks.move(daemon, task, "waiting");
  await expect(row).toContainText("Waiting on you");
  await expect(row.locator("[data-icon]")).toHaveAttribute(
    "data-icon",
    "alert",
  );
  await expect(row).toHaveAttribute("data-attention");
  await expect(sidebar(page).getByRole("heading")).toHaveText(
    "Sessions1 waiting on you",
  );

  // The page lists the tasks again once it reconnects, and the move made
  // meanwhile arrives by that listing or by its change, whichever is later.
  // The fake daemon does not redial on its own, so it connects again.
  await coordinator.restart();
  daemon.close();
  await daemon.connect();
  await tasks.reachable(daemon.id);
  const review = await tasks.move(daemon, waiting, "review");
  await expect(connection(page)).toHaveText("Connected");
  await expect(row).toContainText("Ready for review");
  await expect(row.locator("[data-icon]")).toHaveAttribute("data-icon", "eye");
  await expect(row).toHaveAttribute("data-attention");

  const running = await tasks.move(daemon, review, "running");
  await expect(row).toContainText("Running");
  await expect(row).not.toHaveAttribute("data-attention");
  await expect(sidebar(page).getByRole("heading")).toHaveText("Sessions");

  await tasks.archive(running);
  await expect(row).toBeHidden();
  await expect(sidebar(page)).toContainText("No sessions");
});

test("keyboard commands move between sessions and to the one that needs you", async ({
  page,
  tasks,
  daemon,
}) => {
  await logIn(page);
  const created = [
    await tasks.create("alpha", "claude", daemon.id),
    await tasks.create("beta", "claude", daemon.id),
    await tasks.create("gamma", "claude", daemon.id),
  ];

  // ADR 0058 lists the newest first and breaks a tie by id, and ids ascend
  // in creation order, so two tasks created in one millisecond list oldest
  // first. The test reads the order and moves the task in the last row, which
  // leaves a created task in the first.
  const rows = sidebar(page).getByRole("list").getByRole("link");
  await expect(rows).toHaveCount(3);
  const names = await rows.locator(".task-name").allTextContents();
  const last = created.find((task) => task.repository === names[2]);
  if (last === undefined) throw new Error(`no task named ${names[2]}`);
  const name = last.repository;
  await tasks.move(daemon, last, "preparing", "running", "waiting");
  await expect(rows.nth(2)).toContainText("Waiting on you");
  const heading = page.getByRole("main").getByRole("heading", { level: 1 });
  await page.locator("body").click();

  await page.keyboard.press("Alt+J");
  await expect(rows.nth(0)).toHaveAttribute("aria-current", "page");
  await expect(heading).toHaveText(`${names[0]} Created`);
  await expect(rows.nth(0)).not.toContainText("unread");
  await expect(rows.nth(1)).toContainText("unread");

  await page.keyboard.press("Alt+J");
  await expect(rows.nth(1)).toHaveAttribute("aria-current", "page");
  await page.keyboard.press("Alt+K");
  await expect(rows.nth(0)).toHaveAttribute("aria-current", "page");
  await expect(rows.nth(1)).not.toHaveAttribute("aria-current");

  const waitingRow = sidebar(page).getByRole("link", { name });
  await page.keyboard.press("Alt+A");
  await expect(waitingRow).toHaveAttribute("aria-current", "page");
  await expect(heading).toHaveText(`${name} Waiting on you`);
  await expect(
    page.getByRole("complementary", { name: "Inspector" }),
  ).toContainText("Answer the agent");

  // A change to the open task is read as it arrives.
  await tasks.move(daemon, last, "review");
  await expect(waitingRow).toContainText("Ready for review");
  await expect(heading).toHaveText(`${name} Ready for review`);
  await expect(
    page.getByRole("region", { name: "Before landing" }),
  ).toContainText("Review the change");
  await expect(waitingRow).not.toContainText("unread");

  // The task's own address survives a reload.
  await page.reload();
  await expect(heading).toHaveText(`${name} Ready for review`);
  await expect(waitingRow).toHaveAttribute("aria-current", "page");
});

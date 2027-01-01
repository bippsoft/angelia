// The task creation flow of ADR 0068, against a real coordinator and a fake
// daemon that answers the routed requests. A second daemon is enrolled and
// never connects, so the form must leave its repositories out.
import type { Page } from "@playwright/test";

import { FakeDaemon, Refusal } from "./daemon.ts";
import { expect, logIn, test as base } from "./fixtures.ts";
import { TaskDriver } from "./tasks.ts";

const WORKSPACE = "/state/ws";

const test = base.extend<{ daemon: FakeDaemon; tasks: TaskDriver }>({
  tasks: async ({ coordinator }, use) => {
    await coordinator.bootstrapOwner();
    // The driver enrolls the daemon `e2e`, which never connects.
    const driver = await TaskDriver.connect(coordinator);
    await use(driver);
    driver.close();
  },
  daemon: async ({ coordinator, tasks }, use) => {
    const daemon = await FakeDaemon.enroll(coordinator, "dev-01");
    daemon
      .handle("repository/list", () => ({
        repositories: [
          { id: "re-angelia", path: "/src/angelia", vcs: "jj" },
          { id: "re-docs", path: "/src/docs", vcs: "git" },
        ],
      }))
      .handle("workspace/create", ({ task, repository }) => ({
        task,
        repository,
        vcs: "jj",
        path: `${WORKSPACE}/${String(task)}`,
        base: "0".repeat(40),
      }))
      .handle("environment/resolve", ({ task }) => ({
        task,
        source: "flake",
        set: ["PATH"],
        unset: [],
        flake: {
          shell: "devShells.x86_64-linux.default",
          lock_drift: false,
          cache_hit: true,
          build_ms: 10,
        },
      }))
      // A daemon that hosts sessions reports `running` before it answers
      // `turn/start`, and the client makes no move of its own.
      .handle("turn/start", (_params, { thread }) => {
        daemon.notify("task/report", { task: thread, state: "running" });
        return { turn: "tu-1" };
      });
    await daemon.connect();
    await tasks.reachable(daemon.id);
    await use(daemon);
    daemon.close();
  },
});

function form(page: Page) {
  return page.getByRole("region", { name: "New task" });
}

function preparation(page: Page) {
  return page.getByRole("region", { name: "Preparation" });
}

function step(page: Page, title: string) {
  return preparation(page)
    .getByRole("listitem")
    .filter({
      has: page.locator(".step-title", { hasText: new RegExp(`^${title}$`) }),
    });
}

test("offers only the repositories of connected daemons", async ({
  page,
  daemon,
  tasks,
}) => {
  await logIn(page);
  await page
    .getByRole("navigation", { name: "Sessions" })
    .getByRole("link", { name: "New task" })
    .click();
  await expect(page).toHaveURL(/\/new$/);

  const repository = form(page).getByLabel("Repository");
  await expect(repository.locator("optgroup")).toHaveAttribute(
    "label",
    "dev-01",
  );
  await expect(repository.locator("option")).toHaveText([
    "/src/angelia",
    "/src/docs",
  ]);
  await expect(
    form(page).getByRole("list", { name: "Daemons not offered" }),
  ).toContainText("e2e is not connected");
  expect(daemon.received.map((call) => call.method)).toContain(
    "repository/list",
  );

  daemon.close();
  await tasks.unreachable(daemon.id);
  await form(page).getByRole("button", { name: "List again" }).click();
  await expect(repository.locator("option")).toHaveText(["None offered"]);
  await expect(
    form(page).getByRole("list", { name: "Daemons not offered" }),
  ).toContainText("dev-01 is not connected");
});

test("creates a task from the keyboard and shows its preparation", async ({
  page,
  daemon,
}) => {
  let approved = false;
  let finish: () => void = () => {};
  const built = new Promise<void>((done) => (finish = done));
  daemon
    .handle("environment/resolve", async ({ task }) => {
      if (!approved)
        throw new Refusal(-32006, "the .envrc has no approval", {
          task,
          repository: "re-angelia",
          path: `${WORKSPACE}/${String(task)}/.envrc`,
          sha256: "a".repeat(64),
          content: "use flake\n",
        });
      daemon.notify("environment/status", {
        task,
        source: "envrc",
        state: "building",
        shell: "devShells.x86_64-linux.default",
        log: ["evaluating flake", "building 3 derivations"],
      });
      await built;
      return { task, source: "envrc", set: ["PATH"], unset: [] };
    })
    .handle("envrc/approve", () => {
      approved = true;
      return null;
    });

  await logIn(page);
  await page.locator("body").click();
  await page.keyboard.press("Alt+N");
  const repository = form(page).getByLabel("Repository");
  await expect(repository).toBeFocused();
  await expect(repository.locator("option")).toHaveCount(2);
  // The first repository and agent stay chosen, and Tab reaches the prompt.
  await expect(repository).toHaveValue(`${daemon.id}\nre-angelia`);
  await page.keyboard.press("Tab");
  await expect(form(page).getByLabel("Agent")).toBeFocused();
  await expect(form(page).getByLabel("Agent")).toHaveValue("claude");
  await page.keyboard.press("Tab");
  await page.keyboard.type("Fix the search");
  await page.keyboard.press("Shift+Enter");
  await page.keyboard.type("on the docs site");
  await page.keyboard.press("Enter");

  await expect(page).toHaveURL(/\/tasks\/[^/]+$/);
  const taskId = page.url().split("/").at(-1) ?? "";
  await expect(
    page.getByRole("main").getByRole("heading", { level: 1 }),
  ).toHaveText("angelia Preparing");
  await expect(step(page, "Workspace")).toContainText(`${WORKSPACE}/${taskId}`);

  // The .envrc waits for approval, and its button takes focus.
  await expect(step(page, "Environment")).toContainText(
    `Approve ${WORKSPACE}/${taskId}/.envrc`,
  );
  await expect(preparation(page)).toContainText("use flake");
  const approve = preparation(page).getByRole("button", {
    name: "Approve and continue",
  });
  await expect(approve).toBeFocused();
  await page.keyboard.press("Enter");

  await expect(step(page, "Environment")).toContainText(
    "Building devShells.x86_64-linux.default",
  );
  await expect(preparation(page).getByLabel("Build output")).toHaveText(
    "evaluating flake\nbuilding 3 derivations",
  );
  finish();

  await expect(step(page, "Environment")).toContainText("Loaded from .envrc");
  await expect(step(page, "Agent")).toContainText("Started claude");
  await expect(
    page.getByRole("main").getByRole("heading", { level: 1 }),
  ).toHaveText("angelia Running");
  await expect(
    page.getByRole("navigation", { name: "Sessions" }).getByRole("list"),
  ).toContainText("angelia");

  const approval = daemon.received.find(
    (call) => call.method === "envrc/approve",
  );
  expect(approval?.params).toEqual({ task: taskId, sha256: "a".repeat(64) });
  const turn = daemon.received.find((call) => call.method === "turn/start");
  expect(turn).toEqual({
    method: "turn/start",
    params: { text: "Fix the search\non the docs site", agent: "claude" },
    thread: taskId,
  });
});

test("a stopped step runs again", async ({ page, daemon }) => {
  let refuse = true;
  daemon
    .handle("workspace/create", ({ task, repository }) => {
      if (refuse) {
        refuse = false;
        throw new Refusal(-32005, "the repository has no commit");
      }
      return {
        task,
        repository,
        vcs: "jj",
        path: `${WORKSPACE}/${String(task)}`,
        base: "0".repeat(40),
      };
    })
    // A daemon that hosts no sessions yet answers method not found.
    .handle("turn/start", () => {
      throw new Refusal(-32601, "method not found");
    });

  await logIn(page);
  await page.goto("/new");
  await expect(form(page).getByLabel("Repository")).toHaveValue(
    `${daemon.id}\nre-angelia`,
  );
  await form(page)
    .getByLabel("Repository")
    .selectOption({ label: "/src/docs" });
  await form(page).getByLabel("Agent").selectOption("codex");
  await form(page).getByLabel("Prompt").fill("Add a changelog");
  await form(page).getByRole("button", { name: "Create task" }).click();

  await expect(step(page, "Workspace")).toContainText(
    "the repository has no commit",
  );
  const retry = preparation(page).getByRole("button", {
    name: "Try workspace again",
  });
  await expect(retry).toBeFocused();
  await retry.click();

  await expect(step(page, "Environment")).toContainText(
    "Built from the flake devShell, from the cache",
  );
  await expect(step(page, "Agent")).toContainText(
    "This daemon does not start agents yet.",
  );
  await expect(
    preparation(page).getByRole("button", { name: "Try agent again" }),
  ).toBeVisible();
  await expect(
    page.getByRole("main").getByRole("heading", { level: 1 }),
  ).toHaveText("docs Preparing");
  await expect(page.getByRole("main")).toContainText("codex");
});

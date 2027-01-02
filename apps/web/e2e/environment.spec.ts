// The environment beside each session under ADR 0073 and ADR 0078, against
// a real coordinator and the fake daemon of ADR 0068. The daemon answers
// `environment/resolve` and `environment/list` from a handler each test
// sets, and sends `environment/status` and `environment/changed` to every
// client of the tenant.
import type { Page } from "@playwright/test";
import type { Task } from "@angelia/protocol";

import { FakeDaemon, Refusal } from "./daemon.ts";
import { expect, logIn, test as base } from "./fixtures.ts";
import { TaskDriver } from "./tasks.ts";

const WORKSPACE = "/state/ws";
const SHELL = "devShells.x86_64-linux.default";

const test = base.extend<{ daemon: FakeDaemon; tasks: TaskDriver }>({
  tasks: async ({ coordinator }, use) => {
    await coordinator.bootstrapOwner();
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
      // No daemon starts agents until #35, so each task stays preparing and
      // its environment can resolve again.
      .handle("turn/start", () => {
        throw new Refusal(-32601, "method not found");
      });
    await daemon.connect();
    await tasks.reachable(daemon.id);
    await use(daemon);
    daemon.close();
  },
});

function sessions(page: Page) {
  return page.getByRole("navigation", { name: "Sessions" });
}

function row(page: Page, taskId: string) {
  return sessions(page).locator(`a[href$="/tasks/${taskId}"]`);
}

function segment(page: Page) {
  return page.locator(".status-line").getByRole("link", {
    name: /^Environment,/,
  });
}

function view(page: Page) {
  return page.getByRole("region", { name: /^Environment/ });
}

function source(page: Page, name: string) {
  return view(page)
    .getByRole("listitem")
    .filter({ hasText: new RegExp(`^${name}`) });
}

/** Creates a task from the form and returns its id once its page opens. */
async function createTask(page: Page): Promise<string> {
  await page.goto("/new");
  const form = page.getByRole("region", { name: "New task" });
  await expect(form.getByLabel("Repository").locator("option")).toHaveCount(2);
  await form.getByLabel("Prompt").fill("Fix the search");
  await form.getByRole("button", { name: "Create task" }).click();
  await expect(page).toHaveURL(/\/tasks\/[^/]+$/);
  return page.url().split("/").at(-1) ?? "";
}

/** A task on the fake daemon that has a workspace, made by another client. */
async function preparedTask(
  tasks: TaskDriver,
  daemon: FakeDaemon,
  repository = "re-angelia",
): Promise<Task> {
  const task = await tasks.create(repository, "claude", daemon.id);
  const preparing = await tasks.move(daemon, task, "preparing");
  return tasks.setWorkspace(preparing, `${WORKSPACE}/${task.id}`);
}

test("shows the source beside each session and in its own view", async ({
  page,
  daemon,
  tasks,
}) => {
  daemon.handle("environment/resolve", ({ task }) => ({
    task,
    source: "flake",
    set: ["IN_NIX_SHELL", "PATH"],
    unset: [],
    flake: {
      shell: SHELL,
      lock: "b".repeat(64),
      lock_drift: true,
      cache_hit: true,
      build_ms: 41_000,
    },
  }));

  await logIn(page);
  const taskId = await createTask(page);
  await expect(row(page, taskId)).toContainText("Environment flake · ready");
  await expect(segment(page)).toHaveAccessibleName(
    "Environment, flake · ready",
  );

  // A build that another client started reaches this page too.
  const other = await preparedTask(tasks, daemon, "re-docs");
  daemon.notify("environment/status", {
    task: other.id,
    source: "fallback",
    state: "building",
    shell: SHELL,
    log: ["building 1 derivation"],
  });
  await expect(row(page, other.id)).toContainText(
    "Environment fallback · building",
  );

  await segment(page).click();
  await expect(page).toHaveURL(new RegExp(`/tasks/${taskId}/environment$`));
  await expect(
    page.getByRole("navigation", { name: "Views" }).getByRole("link", {
      name: "Chat",
    }),
  ).not.toHaveAttribute("aria-current", "page");
  await expect(view(page)).toContainText("Environment ready");
  await expect(source(page, ".envrc")).toContainText("not present");
  await expect(source(page, "Flake devShell")).toHaveAttribute(
    "aria-current",
    "true",
  );
  await expect(source(page, "Flake devShell")).toContainText("in use");
  await expect(source(page, "devenv.nix")).toContainText("not reached");
  await expect(source(page, "Generated fallback")).toContainText("not reached");
  await expect(view(page)).toContainText("41 s, when the cache was filled");
  await expect(view(page)).toContainText("Hit, so nothing was evaluated");
  await expect(view(page)).toContainText("Changed since the task base");

  await view(page).getByRole("button", { name: "Rebuild" }).click();
  await expect
    .poll(() =>
      daemon.received
        .filter((call) => call.method === "environment/resolve")
        .map((call) => call.params),
    )
    .toContainEqual({ task: taskId, rebuild: true });
});

test("a failed build links to its log", async ({ page, daemon }) => {
  daemon.handle("environment/resolve", ({ task }) => {
    throw new Refusal(
      -32007,
      `the devShell ${SHELL} did not build: exit code 1`,
      {
        task,
        source: "flake",
        state: "failed",
        shell: SHELL,
        log: [
          "building '/nix/store/x-shell.drv'",
          "error: builder failed with exit code 1",
        ],
        error: "exit code 1",
      },
    );
  });

  await logIn(page);
  const taskId = await createTask(page);
  const preparation = page.getByRole("region", { name: "Preparation" });
  await expect(preparation).toContainText("did not build: exit code 1");
  await expect(
    preparation.getByRole("link", {
      name: "Open the environment and its build log",
    }),
  ).toBeVisible();
  await expect(row(page, taskId)).toContainText("Environment flake · failed");
  await expect(
    page
      .getByRole("complementary", { name: "Inspector" })
      .getByRole("link", { name: "See why the environment failed" }),
  ).toBeVisible();

  await expect(segment(page)).toHaveAccessibleName(
    "Environment, flake · failed",
  );
  await segment(page).click();
  await expect(page).toHaveURL(
    new RegExp(`/tasks/${taskId}/environment#build-log$`),
  );
  const log = view(page).locator("#build-log");
  await expect(log).toHaveText(
    "building '/nix/store/x-shell.drv'\nerror: builder failed with exit code 1",
  );
  await expect(log).toBeFocused();
  await expect(view(page)).toContainText("The environment failed");
  await expect(source(page, "Flake devShell")).toContainText("failed");
});

test("a pending .envrc approval is actionable beside the session", async ({
  page,
  daemon,
  tasks,
}) => {
  let approved = false;
  daemon
    .handle("environment/resolve", ({ task }) => {
      if (!approved)
        throw new Refusal(-32006, "the .envrc has no approval", {
          task,
          repository: "re-angelia",
          path: `${WORKSPACE}/${String(task)}/.envrc`,
          sha256: "c".repeat(64),
          content: "use flake\nexport RUST_LOG=debug\n",
        });
      return { task, source: "envrc", set: ["PATH", "RUST_LOG"], unset: [] };
    })
    .handle("envrc/approve", () => {
      approved = true;
      return null;
    });
  const task = await preparedTask(tasks, daemon);

  await logIn(page);
  await page.goto(`/tasks/${task.id}/environment`);
  await expect(view(page)).toContainText(
    "This page has not seen the environment of this task",
  );
  await expect(segment(page)).toHaveAccessibleName(
    "Environment, not resolved here",
  );
  await view(page).getByRole("button", { name: "Resolve" }).click();

  await expect(view(page)).toContainText("The .envrc needs your approval");
  await expect(
    view(page).getByLabel(`${WORKSPACE}/${task.id}/.envrc`),
  ).toHaveText("use flake\nexport RUST_LOG=debug");
  // The session needs the user while its .envrc waits.
  await expect(row(page, task.id)).toHaveAttribute("data-attention", "");
  await expect(row(page, task.id)).toContainText(
    "Environment envrc · needs approval",
  );
  await expect(
    sessions(page).getByRole("heading", { name: /Sessions/ }),
  ).toContainText("1 waiting on you");
  await expect(
    page
      .getByRole("complementary", { name: "Inspector" })
      .getByRole("link", { name: "Approve the .envrc" }),
  ).toBeVisible();

  await view(page).getByRole("button", { name: "Approve this .envrc" }).click();
  await expect(source(page, ".envrc")).toContainText("in use");
  await expect(view(page)).toContainText("Loaded from .envrc.");
  await expect(row(page, task.id)).not.toHaveAttribute("data-attention");
  await expect(segment(page)).toHaveAccessibleName(
    "Environment, envrc · ready",
  );

  const approval = daemon.received.find(
    (call) => call.method === "envrc/approve",
  );
  expect(approval?.params).toEqual({ task: task.id, sha256: "c".repeat(64) });
});

test("devenv shows as a source the daemon refuses until M2", async ({
  page,
  daemon,
  tasks,
}) => {
  const message =
    "the workspace has devenv.nix and no .envrc or flake.nix, and devenv environments arrive in M2";
  daemon.handle("environment/resolve", ({ task }) => {
    throw new Refusal(-32007, message, {
      task,
      source: "devenv",
      state: "failed",
      shell: "devenv.nix",
      error: message,
    });
  });
  const task = await preparedTask(tasks, daemon);

  await logIn(page);
  await page.goto(`/tasks/${task.id}/environment`);
  await view(page).getByRole("button", { name: "Resolve" }).click();
  await expect(segment(page)).toHaveAccessibleName(
    "Environment, devenv · failed",
  );
  await expect(view(page)).toContainText(message);
  await expect(source(page, "devenv.nix")).toHaveAttribute(
    "aria-current",
    "true",
  );
  await expect(source(page, "Flake devShell")).toContainText("not present");
  await expect(source(page, "Generated fallback")).toContainText("not reached");
  await expect(view(page).getByRole("button", { name: "Rebuild" })).toHaveCount(
    0,
  );
});

test("the daemon's records show after a reload without a build", async ({
  page,
  daemon,
  tasks,
}) => {
  const waiting = await preparedTask(tasks, daemon);
  const built = await preparedTask(tasks, daemon, "re-docs");
  const approval = {
    task: waiting.id,
    repository: "re-angelia",
    path: `${WORKSPACE}/${waiting.id}/.envrc`,
    sha256: "d".repeat(64),
    content: "export RUST_LOG=debug\n",
  };
  const ready = {
    task: built.id,
    phase: "ready",
    source: "flake",
    shell: SHELL,
    environment: {
      task: built.id,
      source: "flake",
      set: ["PATH"],
      unset: [],
      flake: {
        shell: SHELL,
        lock_drift: false,
        cache_hit: false,
        build_ms: 12_000,
      },
    },
  };
  let records: unknown[] = [
    { task: waiting.id, phase: "approval", source: "envrc", approval },
    ready,
  ];
  daemon.handle("environment/list", () => ({ environments: records }));

  await logIn(page);
  await expect(row(page, waiting.id)).toContainText(
    "Environment envrc · needs approval",
  );
  await expect(row(page, waiting.id)).toHaveAttribute("data-attention", "");
  await expect(row(page, built.id)).toContainText("Environment flake · ready");

  // An outcome that another client asked for reaches this page.
  const failed = {
    task: built.id,
    phase: "failed",
    source: "flake",
    shell: SHELL,
    log: ["error: builder failed with exit code 1"],
    error: "exit code 1",
  };
  records = [records[0], failed];
  daemon.notify("environment/changed", failed);
  await expect(row(page, built.id)).toContainText("Environment flake · failed");

  await page.reload();
  await expect(row(page, built.id)).toContainText("Environment flake · failed");
  await row(page, waiting.id).click();
  await expect(segment(page)).toHaveAccessibleName(
    "Environment, envrc · needs approval",
  );
  await segment(page).click();
  await expect(view(page)).toContainText("The .envrc needs your approval");
  await expect(view(page).getByLabel(approval.path)).toHaveText(
    "export RUST_LOG=debug",
  );
  await expect(
    view(page).getByRole("button", { name: "Approve this .envrc" }),
  ).toBeVisible();
  // The page learned both from the daemon and resolved nothing itself.
  expect(
    daemon.received.filter((call) => call.method === "environment/resolve"),
  ).toEqual([]);
});

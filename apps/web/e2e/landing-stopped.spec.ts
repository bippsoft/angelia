// Why a landing stopped, under ADR 0085, against a real coordinator and the
// fake daemon. The daemon reports the stop with `task/report`, the
// coordinator keeps it on the task, and the task page shows it until the
// next landing starts.
import { FakeDaemon } from "./daemon.ts";
import { expect, logIn, test as base } from "./fixtures.ts";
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
    daemon
      .handle("repository/list", () => ({
        repositories: [{ id: "re-angelia", path: "/src/angelia", vcs: "git" }],
      }))
      .handle("thread/read", (_params, { thread }) => ({
        id: thread,
        turns: [],
      }));
    await daemon.connect();
    await tasks.reachable(daemon.id);
    await use(daemon);
    daemon.close();
  },
});

const MOVED =
  "the target refs/heads/main is at 5e5e5e5 on `origin`, not at the parent aaaaaaa the signer saw";

test("a stopped landing shows its reason until the next landing starts", async ({
  page,
  tasks,
  daemon,
}) => {
  const created = await tasks.create("re-angelia", "claude", daemon.id);
  const task = await tasks.move(
    daemon,
    created,
    "preparing",
    "running",
    "review",
    "landing",
  );
  await logIn(page);
  await page
    .getByRole("navigation", { name: "Sessions" })
    .locator(`a[href$="/tasks/${task.id}"]`)
    .click();
  const session = page.getByRole("region", { name: "Session" });
  const stopped = session.getByRole("status", {
    name: "The target branch moved",
  });
  await expect(session.getByRole("region", { name: "Chat" })).toBeVisible();
  await expect(stopped).toHaveCount(0);

  daemon.notify("task/report", {
    task: task.id,
    state: "review",
    stopped: { code: "target_moved", message: MOVED },
  });
  await expect(stopped).toBeVisible();
  await expect(stopped).toHaveAttribute("data-code", "target_moved");
  await expect(stopped).toContainText(MOVED);

  // The coordinator keeps the reason, so a reload shows it again.
  await page.reload();
  await expect(stopped).toBeVisible();

  // A rejected signature replaces it on a task that stays in review.
  daemon.notify("task/report", {
    task: task.id,
    state: "review",
    stopped: {
      code: "signature_rejected",
      message: "`gpgv` reported BADSIG",
    },
  });
  const rejected = session.getByRole("status", {
    name: "The signature was rejected",
  });
  await expect(rejected).toContainText("`gpgv` reported BADSIG");
  await expect(stopped).toHaveCount(0);

  // The next landing clears it.
  await tasks.move(daemon, task, "landing");
  await expect(rejected).toHaveCount(0);
});

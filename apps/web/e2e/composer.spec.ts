// The composer, its history search and the status line of ADR 0026 and
// ADR 0087, against a real coordinator and the fake daemon of ADR 0068. The
// daemon answers `thread/read` and `turn/start` and pushes the turn and item
// notifications a real daemon sends.
import type { Page } from "@playwright/test";
import type { Item, Task, TaskState, Thread, Turn } from "@angelia/protocol";

import { FakeDaemon } from "./daemon.ts";
import { expect, logIn, test as base } from "./fixtures.ts";
import { TaskDriver } from "./tasks.ts";

interface Fixtures {
  tasks: TaskDriver;
  daemon: FakeDaemon;
  /** The thread the daemon answers for each task, empty when unset. */
  threads: Map<string, Thread>;
}

const test = base.extend<Fixtures>({
  tasks: async ({ coordinator }, use) => {
    await coordinator.bootstrapOwner();
    const driver = await TaskDriver.connect(coordinator);
    await use(driver);
    driver.close();
  },
  // Playwright reads a fixture's dependencies from its first parameter, so
  // one without any takes an empty pattern.
  // eslint-disable-next-line no-empty-pattern
  threads: async ({}, use) => {
    await use(new Map());
  },
  daemon: async ({ coordinator, tasks, threads }, use) => {
    const daemon = await FakeDaemon.enroll(coordinator, "dev-01");
    daemon
      .handle("repository/list", () => ({
        repositories: [{ id: "re-angelia", path: "/src/angelia", vcs: "jj" }],
      }))
      .handle("thread/read", (_params, { thread }) => ({
        ...(threads.get(thread ?? "") ?? { turns: [] }),
        id: thread,
      }));
    await daemon.connect();
    await tasks.reachable(daemon.id);
    await use(daemon);
    daemon.close();
  },
});

const PATH: Partial<Record<TaskState, TaskState[]>> = {
  created: [],
  running: ["preparing", "running"],
  review: ["preparing", "running", "review"],
};

/** Logs in and opens a task in `state` on the fake daemon, serving `thread`. */
async function openTask(
  page: Page,
  { tasks, daemon, threads }: Fixtures,
  state: TaskState,
  thread?: Thread,
): Promise<Task> {
  const created = await tasks.create("re-angelia", "claude", daemon.id);
  const task = await tasks.move(daemon, created, ...(PATH[state] ?? []));
  if (thread !== undefined) threads.set(task.id, thread);
  await logIn(page);
  await page
    .getByRole("navigation", { name: "Sessions" })
    .locator(`a[href$="/tasks/${task.id}"]`)
    .click();
  await expect(page.getByRole("region", { name: "Chat" })).toBeVisible();
  return task;
}

const message = (id: string, text: string): Item => ({
  id,
  status: "completed",
  content: { type: "user_message", text },
});

/** A thread of one completed turn per prompt. */
const promptThread = (...prompts: string[]): Thread => ({
  id: "",
  turns: prompts.map((text, at): Turn => ({
    id: `tu-${at}`,
    status: "completed",
    items: [message(`it-${at}`, text)],
  })),
});

function field(page: Page) {
  return page.getByRole("textbox", { name: "Message the agent" });
}

test("sending a prompt starts a turn, and Alt+S stops it", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const task = await openTask(page, { tasks, daemon, threads }, "review");
  daemon.handle("turn/start", (params) => {
    daemon.notify(
      "turn/started",
      { turn: { id: "tu-1", status: "in_progress" } },
      task.id,
    );
    daemon.notify(
      "item/started",
      { turn: "tu-1", item: message("it-1", String(params.text)) },
      task.id,
    );
    return { turn: "tu-1" };
  });
  daemon.handle("turn/interrupt", (params) => {
    daemon.notify(
      "turn/completed",
      { turn: { id: params.turn, status: "interrupted" } },
      task.id,
    );
    return null;
  });

  const send = page.getByRole("button", { name: "Send" });
  await expect(send).toBeDisabled();
  await field(page).fill("Run the tests.");
  await field(page).press("Shift+Enter");
  await field(page).pressSequentially("Then lint.");
  await expect(field(page)).toHaveValue("Run the tests.\nThen lint.");
  await field(page).press("Enter");

  const chat = page.getByRole("region", { name: "Chat" });
  await expect(chat.getByText("Then lint.")).toBeVisible();
  await expect(field(page)).toHaveValue("");
  const start = daemon.received.find(
    (request) => request.method === "turn/start",
  );
  expect(start?.thread).toBe(task.id);
  expect(start?.params).toEqual({
    text: "Run the tests.\nThen lint.",
    agent: "claude",
  });

  // While the turn runs nothing more is sent, and the shortcut stops it.
  await field(page).fill("And the docs.");
  await expect(send).toBeDisabled();
  await field(page).press("Enter");
  await expect(field(page)).toHaveValue("And the docs.");
  const stop = page.getByRole("button", { name: "Stop" });
  await expect(stop).toBeVisible();
  await page.keyboard.press("Alt+S");
  await expect(chat.getByText("Interrupted")).toBeVisible();
  expect(
    daemon.received.find((request) => request.method === "turn/interrupt")
      ?.params,
  ).toEqual({ turn: "tu-1" });
  await expect(stop).toBeHidden();
  await expect(send).toBeEnabled();
  expect(
    daemon.received.filter((request) => request.method === "turn/start"),
  ).toHaveLength(1);
});

test("a refused prompt stays in the composer with the reason", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  await openTask(page, { tasks, daemon, threads }, "running");
  await field(page).fill("Go on.");
  await field(page).press("Enter");
  await expect(page.getByRole("alert")).toContainText(
    "The prompt was not sent.",
  );
  await expect(field(page)).toHaveValue("Go on.");
});

test("a task before its agent starts takes no prompt", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  await openTask(page, { tasks, daemon, threads }, "created");
  await expect(field(page)).toBeDisabled();
  await expect(field(page)).toHaveAttribute(
    "placeholder",
    "The composer opens once the agent starts.",
  );
});

test("history search is bound to Alt+P, and the arrows recall prompts", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const thread = promptThread(
    "List the files in the workspace.",
    "Run the sidebar tests.",
    "Fix the sidebar icon.",
  );
  await openTask(page, { tasks, daemon, threads }, "review", thread);
  daemon.handle("turn/start", () => ({ turn: "tu-9" }));

  // A prompt sent from this device joins the history first.
  await field(page).fill("Write the changelog.");
  await field(page).press("Enter");
  await expect(field(page)).toHaveValue("");

  await page.keyboard.press("Alt+P");
  const search = page.getByRole("combobox", { name: "Search earlier prompts" });
  await expect(search).toBeFocused();
  const options = page
    .getByRole("listbox", { name: "Earlier prompts" })
    .getByRole("option");
  await expect(options).toHaveText([
    "Fix the sidebar icon.",
    "Run the sidebar tests.",
    "List the files in the workspace.",
    "Write the changelog.",
  ]);
  await search.fill("sidebar");
  await expect(options).toHaveText([
    "Fix the sidebar icon.",
    "Run the sidebar tests.",
  ]);
  await expect(options.first()).toHaveAttribute("aria-selected", "true");
  await search.press("ArrowDown");
  await expect(options.nth(1)).toHaveAttribute("aria-selected", "true");
  await search.press("Enter");
  await expect(search).toBeHidden();
  await expect(field(page)).toBeFocused();
  await expect(field(page)).toHaveValue("Run the sidebar tests.");

  // Escape closes the search and leaves the draft alone.
  await page.keyboard.press("Alt+P");
  await search.fill("nothing like this");
  await expect(page.getByText("No earlier prompt matches.")).toBeVisible();
  await search.press("Escape");
  await expect(search).toBeHidden();
  await expect(field(page)).toHaveValue("Run the sidebar tests.");

  // Up walks back from an empty field and Down returns to the draft.
  await field(page).fill("");
  await field(page).press("ArrowUp");
  await expect(field(page)).toHaveValue("Fix the sidebar icon.");
  await field(page).press("ArrowUp");
  await expect(field(page)).toHaveValue("Run the sidebar tests.");
  await field(page).press("ArrowDown");
  await field(page).press("ArrowDown");
  await expect(field(page)).toHaveValue("");

  // The device keeps what it sent under the user's id until the session
  // ends.
  const kept = () =>
    page.evaluate(() =>
      Object.keys(localStorage)
        .filter((name) => name.startsWith("angelia.prompt_history"))
        .map((name) => [name.split(".").length, localStorage.getItem(name)]),
    );
  expect(await kept()).toEqual([[3, JSON.stringify(["Write the changelog."])]]);
  await page.keyboard.press("Alt+Shift+Q");
  await expect(page).toHaveURL(/\/login/);
  expect(await kept()).toEqual([]);
});

test("the status line and the inspector follow each turn live", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const task = await openTask(page, { tasks, daemon, threads }, "running");
  const status = page.locator(".status-line");
  const model = status.locator('[data-segment="model"]');
  const footer = page
    .getByRole("complementary", { name: "Inspector" })
    .locator(".usage");
  await expect(model).toHaveText("claude");
  await expect(footer).toHaveText("No context use or cost yet");

  const send = (method: string, turn: Turn) =>
    daemon.notify(method, { turn }, task.id);
  send("turn/started", {
    id: "tu-1",
    status: "in_progress",
    model: "claude-opus-4-5",
  });
  await expect(model).toHaveText("claude-opus-4-5");
  send("turn/completed", {
    id: "tu-1",
    status: "completed",
    model: "claude-opus-4-5",
    usage: {
      input_tokens: 70000,
      output_tokens: 6000,
      context_tokens: 76000,
      context_window: 200000,
      cost_usd: 0.25,
    },
  });
  await expect(footer).toHaveText("Context 38% · $0.25");
  send("turn/completed", {
    id: "tu-2",
    status: "completed",
    model: "claude-sonnet-4-5",
    usage: { input_tokens: 10, output_tokens: 5, cost_usd: 0.17 },
  });
  await expect(footer).toHaveText("Context 38% · $0.42");
  await expect(model).toHaveText("claude-sonnet-4-5");

  // With the inspector on its rail, the status line carries the usage.
  const usage = status.locator('[data-segment="usage"]');
  await expect(usage).toHaveCount(0);
  await page.keyboard.press("Alt+I");
  await expect(usage).toHaveText("Context 38% · $0.42");
  await page.keyboard.press("Alt+I");
  await expect(usage).toHaveCount(0);
});

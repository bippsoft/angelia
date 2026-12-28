// The chat of ADR 0026 and ADR 0077, against a real coordinator and the fake
// daemon of ADR 0068. The daemon answers `thread/read` with the threads in
// `threads/`, which the Claude adapter records from the fake agent's
// fixtures and a daemon test keeps current, and it pushes turn and item
// notifications on the task's thread.
import { readFile } from "node:fs/promises";
import { join } from "node:path";

import type { Locator, Page } from "@playwright/test";
import type { Item, Task, Thread } from "@angelia/protocol";

import { FakeDaemon } from "./daemon.ts";
import { expect, isMac, logIn, test as base } from "./fixtures.ts";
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

async function fixture(name: string): Promise<Thread> {
  const path = join(import.meta.dirname, "threads", `${name}.json`);
  return JSON.parse(await readFile(path, "utf8")) as Thread;
}

/** Logs in and opens a new task on the fake daemon, serving `thread`. */
async function openTask(
  page: Page,
  { tasks, daemon, threads }: Fixtures,
  thread?: Thread,
): Promise<{ task: Task; chat: Locator }> {
  const task = await tasks.create("re-angelia", "claude", daemon.id);
  if (thread !== undefined) threads.set(task.id, thread);
  await logIn(page);
  await page
    .getByRole("navigation", { name: "Sessions" })
    .locator(`a[href$="/tasks/${task.id}"]`)
    .click();
  return { task, chat: page.getByRole("region", { name: "Chat" }) };
}

/** The value of a color token as the page computes a color. */
function token(page: Page, name: string): Promise<string> {
  return page.evaluate((name) => {
    const probe = document.createElement("span");
    probe.style.color = `var(--color-${name})`;
    document.body.append(probe);
    const color = getComputedStyle(probe).color;
    probe.remove();
    return color;
  }, name);
}

/** The color of the first icon in a card's head, which shows its status. */
function statusColor(head: Locator): Promise<string> {
  return head
    .locator(".icon")
    .first()
    .evaluate((icon) => getComputedStyle(icon).color);
}

test("messages and tool cards render the fake agent's thread", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const thread = await fixture("claude-bash-approval");
  const { task, chat } = await openTask(
    page,
    { tasks, daemon, threads },
    thread,
  );
  await expect(
    chat.getByText("List the files in the workspace."),
  ).toBeVisible();
  await expect(
    chat.getByText("The workspace holds README.md and src."),
  ).toBeVisible();
  expect(
    daemon.received.find((request) => request.method === "thread/read")?.thread,
  ).toBe(task.id);

  // The failed command opens by itself, and the one that ran stays folded.
  const failed = chat.getByRole("button", {
    name: "Failed Bash ls missing exit 2",
  });
  await expect(failed).toHaveAttribute("aria-expanded", "true");
  await expect(chat.getByText("No such file or directory")).toBeVisible();
  const listed = chat.getByRole("button", { name: "Done Bash ls" });
  await expect(listed).toHaveAttribute("aria-expanded", "false");
  await expect(chat.getByText("README.md src")).toBeHidden();
  await expect(chat.locator(".tool-card")).toHaveCount(3);
  await expect(chat.locator(".tool-card").nth(1)).toHaveText(
    "Done Approval ls Allow",
  );

  // The cards open and close from the keyboard.
  await listed.focus();
  await page.keyboard.press("Enter");
  await expect(listed).toHaveAttribute("aria-expanded", "true");
  await expect(
    chat.locator("pre", { hasText: /^README\.md\nsrc$/ }),
  ).toBeVisible();
  await page.keyboard.press("Space");
  await expect(listed).toHaveAttribute("aria-expanded", "false");
  await page.keyboard.press("Tab");
  await expect(failed).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(failed).toHaveAttribute("aria-expanded", "false");
  await expect(chat.getByText("No such file or directory")).toBeHidden();
});

test("edits show their diffs inline", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const thread = await fixture("claude-write-edit");
  const { chat } = await openTask(page, { tasks, daemon, threads }, thread);
  const edit = chat.getByRole("button", { name: "Done Edit notes.md +1 −1" });
  await expect(edit).toHaveAttribute("aria-expanded", "true");
  const diff = chat.getByLabel("notes.md").last();
  await expect(diff.locator('[data-line="removed"]')).toHaveText("-# Notes");
  await expect(diff.locator('[data-line="added"]')).toHaveText(
    "+# Project notes",
  );
  await edit.press("Enter");
  await expect(diff).toBeHidden();
});

test("thinking blocks fold, and a command hides them", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const thread = await fixture("claude-text-turn");
  const { chat } = await openTask(page, { tasks, daemon, threads }, thread);
  await expect(chat.getByText("You are welcome.")).toBeVisible();
  const block = chat.getByRole("button", { name: "Done Thinking" });
  const reasoning = chat.getByText("The user wants a summary.");
  await expect(block).toHaveAttribute("aria-expanded", "false");
  await expect(reasoning).toBeHidden();
  await block.press("Enter");
  await expect(reasoning).toBeVisible();
  await expect(chat.locator(".thinking-card .card-body")).toHaveCSS(
    "color",
    await token(page, "thinking"),
  );

  await page.keyboard.press("Alt+H");
  await expect(block).toBeHidden();
  await expect(chat.getByText("It is a demo service.")).toBeVisible();

  // The choice outlives a reload, and the palette reaches the command.
  await page.reload();
  await expect(chat.getByText("You are welcome.")).toBeVisible();
  await expect(block).toBeHidden();
  await page.keyboard.press((await isMac(page)) ? "Meta+K" : "Control+K");
  await page.getByRole("combobox", { name: "Command" }).fill("thinking");
  await expect(page.getByRole("option").first()).toHaveText(
    /Show or hide thinking/,
  );
  await page.keyboard.press("Enter");
  await expect(block).toBeVisible();
  await expect(block).toHaveAttribute("aria-expanded", "false");
});

test("each tool state has its own token color, live from the daemon", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const { task, chat } = await openTask(page, { tasks, daemon, threads });
  await expect(chat.getByText("No turns yet.")).toBeVisible();
  const send = (method: string, params: unknown) =>
    daemon.notify(method, params, task.id);
  const call = (status: Item["status"], output?: string): Item => ({
    id: "it-2",
    status,
    content: {
      type: "tool_call",
      kind: "execute",
      name: "Bash",
      title: "just test",
      input: { command: "just test" },
      ...(output === undefined ? {} : { output }),
    },
  });

  send("turn/started", { turn: { id: "tu-1", status: "in_progress" } });
  await expect(chat.getByText("Working")).toBeVisible();
  send("item/started", {
    turn: "tu-1",
    item: {
      id: "it-1",
      status: "completed",
      content: { type: "user_message", text: "Run the tests." },
    },
  });
  send("item/started", { turn: "tu-1", item: call("pending") });

  const colors: string[] = [];
  const card = chat.locator(".tool-card .card-head");
  for (const [status, label, name] of [
    ["pending", "Waiting", "warning"],
    ["in_progress", "Running", "accent_text"],
    ["completed", "Done", "success"],
    ["failed", "Failed", "danger"],
  ] as const) {
    if (status !== "pending")
      send("item/updated", { turn: "tu-1", item: call(status, "1 passed") });
    await expect(card).toHaveText(new RegExp(`^${label}`));
    const color = await token(page, name);
    await expect.poll(() => statusColor(card)).toBe(color);
    colors.push(color);
  }
  expect(new Set(colors).size).toBe(4);

  // Output and messages grow by deltas while the turn runs.
  send("item/delta", { turn: "tu-1", item: "it-2", text: "\n1 failed" });
  await expect(chat.locator(".tool-card pre")).toHaveText("1 passed\n1 failed");
  send("item/started", {
    turn: "tu-1",
    item: {
      id: "it-3",
      status: "in_progress",
      content: { type: "agent_message", text: "One test " },
    },
  });
  send("item/delta", { turn: "tu-1", item: "it-3", text: "failed." });
  await expect(chat.getByText("One test failed.")).toBeVisible();
  send("turn/completed", { turn: { id: "tu-1", status: "completed" } });
  await expect(chat.getByText("Working")).toBeHidden();
  await expect(chat.getByText("Run the tests.")).toBeVisible();
});

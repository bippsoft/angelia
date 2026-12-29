// The chat of ADR 0026 and ADR 0077, against a real coordinator and the fake
// daemon of ADR 0068. The daemon answers `thread/read` with the threads in
// `threads/`, which the Claude adapter records from the fake agent's
// fixtures and a daemon test keeps current, and it pushes turn and item
// notifications on the task's thread.
import { readFile } from "node:fs/promises";
import { join } from "node:path";

import type { Locator, Page } from "@playwright/test";
import type { Item, Task, Thread, TodoStatus } from "@angelia/protocol";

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

test("edits show their diffs inline, highlighted in the theme's tokens", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const thread = await fixture("claude-write-edit");
  const { chat } = await openTask(page, { tasks, daemon, threads }, thread);
  const edit = chat.getByRole("button", { name: "Done Edit notes.md +1 −1" });
  await expect(edit).toHaveAttribute("aria-expanded", "true");
  // The group leaves the accessibility tree once its card closes, so the
  // last check finds it by its label.
  const diff = chat.locator('.file-diff[aria-label="notes.md"]').last();
  await expect(diff).toHaveAccessibleName("notes.md");
  const removed = diff.locator(".diff-code-delete");
  const added = diff.locator(".diff-code-insert");
  await expect(removed).toHaveText("# Notes");
  await expect(added).toHaveText("# Project notes");
  await expect(removed).toHaveCSS(
    "background-color",
    await token(page, "removed"),
  );
  await expect(added).toHaveCSS("background-color", await token(page, "added"));
  // The markdown grammar marks the heading, which takes `accent_text`.
  await expect(added.locator(".hljs-section")).toHaveCSS(
    "color",
    await token(page, "accent_text"),
  );
  await edit.press("Enter");
  await expect(diff).toBeHidden();
});

test("each file of a diff takes the grammar of its extension", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const { task, chat } = await openTask(page, { tasks, daemon, threads });
  await expect(chat.getByText("No turns yet.")).toBeVisible();
  daemon.notify(
    "turn/started",
    { turn: { id: "tu-1", status: "in_progress" } },
    task.id,
  );
  daemon.notify(
    "item/started",
    {
      turn: "tu-1",
      item: {
        id: "it-1",
        status: "completed",
        content: {
          type: "diff",
          changes: [
            {
              path: "src/tasks.ts",
              change: "update",
              diff: '@@ -1,2 +1,2 @@\n const held = new Map();\n-held.set("a", 1);\n+held.set("b", 2);\n',
            },
            {
              path: "NOTICE",
              change: "add",
              diff: "@@ -0,0 +1 @@\n+const is plain text here.\n",
            },
          ],
        },
      },
    },
    task.id,
  );
  const code = chat.getByRole("group", { name: "src/tasks.ts" });
  await expect(code.locator(".hljs-keyword").first()).toHaveText("const");
  await expect(code.locator(".hljs-keyword").first()).toHaveCSS(
    "color",
    await token(page, "accent_text"),
  );
  await expect(code.locator(".diff-code-insert .hljs-string")).toHaveCSS(
    "color",
    await token(page, "success"),
  );
  await expect(code.locator(".diff-code-insert .hljs-number")).toHaveCSS(
    "color",
    await token(page, "warning"),
  );
  // A file with no registered grammar is plain.
  const plain = chat.getByRole("group", { name: "NOTICE" });
  await expect(plain.locator(".diff-code-insert")).toHaveText(
    "const is plain text here.",
  );
  await expect(plain.locator('[class*="hljs-"]')).toHaveCount(0);
});

test("the plan shows once, as a tree of its latest revision", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const thread = await fixture("claude-todo-write");
  const { chat } = await openTask(page, { tasks, daemon, threads }, thread);
  await expect(
    chat.getByText("The changelog is done and the tag is next."),
  ).toBeVisible();
  await expect(chat.locator(".plan-card")).toHaveCount(1);
  const plan = chat.getByRole("button", { name: "Done Plan 1 of 2 done" });
  await expect(plan).toHaveAttribute("aria-expanded", "true");
  const steps = chat.locator(".plan-steps li");
  await expect(steps).toHaveText([
    "Done Update the changelog",
    "In progress Tagging the release",
  ]);
  for (const [at, name] of [
    [0, "success"],
    [1, "accent_text"],
  ] as const)
    await expect(steps.nth(at).locator(".icon")).toHaveCSS(
      "color",
      await token(page, name),
    );
  await plan.press("Enter");
  await expect(steps.first()).toBeHidden();
});

test("a step left out is abandoned, and a long plan folds", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const { task, chat } = await openTask(page, { tasks, daemon, threads });
  await expect(chat.getByText("No turns yet.")).toBeVisible();
  const plan = (id: string, entries: [string, string, TodoStatus][]): Item => ({
    id,
    status: "completed",
    content: {
      type: "todo_list",
      entries: entries.map(([phase, text, status]) => ({
        phase,
        text,
        status,
      })),
    },
  });
  const first: [string, string, TodoStatus][] = [
    ["explore", "Read the task client", "completed"],
    ["explore", "Find the merge sites", "completed"],
    ["implement", "Keep the higher revision", "completed"],
    ["implement", "Mark unread tasks", "in_progress"],
    ["implement", "Write the docs", "pending"],
    ["implement", "Draw the sidebar icon", "pending"],
    ["verify", "Run the unit tests", "pending"],
    ["verify", "Run the browser tests", "pending"],
    ["verify", "Check the lint", "pending"],
  ];
  const send = (method: string, params: unknown) =>
    daemon.notify(method, params, task.id);
  send("turn/started", { turn: { id: "tu-1", status: "in_progress" } });
  send("item/started", { turn: "tu-1", item: plan("it-1", first) });
  await expect(
    chat.getByRole("button", { name: "Show all 9 steps" }),
  ).toHaveAttribute("aria-expanded", "false");

  // The next revision drops the docs and starts on the icon.
  send("item/started", {
    turn: "tu-1",
    item: plan("it-2", [
      ...first.slice(0, 3),
      ["implement", "Mark unread tasks", "completed"],
      ["implement", "Draw the sidebar icon", "in_progress"],
      ...first.slice(6),
    ]),
  });
  await expect(chat.locator(".plan-card")).toHaveCount(1);
  await expect(
    chat.getByRole("button", { name: "Done Plan 4 of 9 done 1 abandoned" }),
  ).toBeVisible();
  const shown = chat.locator(".plan-tree li li");
  await expect(shown).toHaveText(["In progress Draw the sidebar icon"]);
  await expect(chat.locator(".plan-phase")).toHaveText(["implement"]);

  const more = chat.getByRole("button", { name: "Show all 9 steps" });
  await more.press("Enter");
  await expect(shown).toHaveCount(9);
  await expect(chat.locator(".plan-phase")).toHaveText([
    "explore",
    "implement",
    "verify",
  ]);
  const dropped = shown.filter({ hasText: "Write the docs" });
  await expect(dropped).toHaveText("Abandoned Write the docs");
  await expect(dropped).toHaveCSS("text-decoration-line", "line-through");
  await expect(dropped).toHaveCSS("color", await token(page, "muted"));
  const less = chat.getByRole("button", { name: "Show fewer steps" });
  await expect(less).toHaveAttribute("aria-expanded", "true");
  await less.click();
  await expect(shown).toHaveCount(1);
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

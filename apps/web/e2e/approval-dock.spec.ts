// The approval dock and the ask form of ADR 0086, against a real coordinator
// and the fake daemon of ADR 0068. Each request comes from a thread in
// `threads/`, which the Claude adapter records from the fake agent's
// fixtures, cut back to the moment the adapter asks. The daemon sends the
// item's prompt or questions as the adapter does, and the test reads the
// answer the page sends back. For a scope other than Once the daemon then
// reports the answer as the real daemon does under ADR 0081, so the
// coordinator stores the rule that `rule/list` returns.
import { readFile } from "node:fs/promises";
import { join } from "node:path";

import type { Locator, Page } from "@playwright/test";
import type {
  ApprovalParams,
  AskParams,
  Item,
  Question,
  Task,
  Thread,
} from "@angelia/protocol";

import { type Answer, FakeDaemon } from "./daemon.ts";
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

async function recorded(name: string): Promise<Thread> {
  const path = join(import.meta.dirname, "threads", `${name}.json`);
  return JSON.parse(await readFile(path, "utf8")) as Thread;
}

/**
 * The thread as it stood while the adapter waited on item `id`, with that
 * item pending and nothing after it, and the item itself.
 */
function waitingOn(thread: Thread, id: string): { thread: Thread; item: Item } {
  const turns = thread.turns ?? [];
  const at = turns.findIndex((turn) =>
    (turn.items ?? []).some((item) => item.id === id),
  );
  const turn = turns[at];
  const items = turn?.items ?? [];
  const found = items.findIndex((item) => item.id === id);
  const item = items[found];
  if (turn === undefined || item === undefined)
    throw new Error(`the thread holds no item ${id}`);
  const content = { ...item.content } as Record<string, unknown>;
  delete content.decision;
  delete content.answers;
  const pending = { ...item, status: "pending", content } as Item;
  return {
    thread: {
      ...thread,
      turns: [
        ...turns.slice(0, at),
        {
          ...turn,
          status: "in_progress",
          items: [...items.slice(0, found), pending],
        },
      ],
    },
    item: pending,
  };
}

/** The `approval/request` the adapter sent for the pending item `item`. */
function approvalOf(thread: Thread, item: Item): ApprovalParams {
  if (item.content.type !== "approval")
    throw new Error(`${item.id} asks no approval`);
  const turn = (thread.turns ?? []).at(-1)?.id ?? "";
  return { item: item.id, turn, prompt: item.content.prompt };
}

/** Logs in and opens a new task on the fake daemon, serving `thread`. */
async function openTask(
  page: Page,
  { tasks, daemon, threads }: Fixtures,
  thread?: Thread,
): Promise<{ task: Task; dock: Locator }> {
  const task = await tasks.create("re-angelia", "claude", daemon.id);
  if (thread !== undefined) threads.set(task.id, thread);
  return { task, dock: await showTask(page, task) };
}

/** Logs in, opens `task` and returns its dock. */
async function showTask(page: Page, task: Task): Promise<Locator> {
  await logIn(page);
  await page
    .getByRole("navigation", { name: "Sessions" })
    .locator(`a[href$="/tasks/${task.id}"]`)
    .click();
  const chat = page.getByRole("region", { name: "Chat" });
  await expect(chat.getByText("Reading the thread")).toBeHidden();
  return chat.getByRole("region", { name: "Waiting on you" });
}

/** Reports an answer as the real daemon does, so the coordinator audits it. */
function report(
  daemon: FakeDaemon,
  task: Task,
  params: ApprovalParams,
  answer: Answer,
): void {
  const result = answer.result as { option: string; scope: unknown };
  const kind = params.prompt.options.find(
    (option) => option.id === result.option,
  )?.kind;
  daemon.notify(
    "approval/report",
    {
      task: task.id,
      item: params.item,
      request: answer.id,
      client: answer.routing.client,
      effect: kind?.startsWith("allow") === true ? "allow" : "reject",
      scope: result.scope,
    },
    task.id,
  );
}

test("Approve answers a recorded call once and the dock empties", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const { thread, item } = waitingOn(
    await recorded("claude-bash-approval"),
    "it-4",
  );
  const params = approvalOf(thread, item);
  const { task, dock } = await openTask(
    page,
    { tasks, daemon, threads },
    thread,
  );
  daemon.request("approval/request", params, "da-1", task.id);

  const card = dock.getByRole("region", { name: "Approval needed" });
  await expect(card).toBeVisible();
  await expect(card.getByLabel("Call", { exact: true })).toHaveText("ls");
  await expect(card.getByText("Bash", { exact: true })).toBeVisible();
  await expect(card.getByRole("radio", { name: "Once" })).toBeChecked();
  await expect(card.getByRole("radio", { name: "This call" })).toBeVisible();
  await expect(
    card.getByRole("checkbox", { name: "Remember in this repository" }),
  ).toBeDisabled();
  await expect(card.getByText("Applies to this call only.")).toBeVisible();
  const approve = card.getByRole("button", { name: "Approve" });
  await expect(approve).toHaveAttribute("aria-keyshortcuts", "Alt+Y");
  await expect(
    card.getByRole("button", { name: "Deny", exact: true }),
  ).toHaveAttribute("aria-keyshortcuts", "Alt+X");
  await expect(
    card.getByRole("button", { name: "Deny and stop" }),
  ).toBeVisible();

  await approve.click();
  expect((await daemon.answer("da-1")).result).toEqual({
    option: "allow",
    scope: { type: "once" },
  });
  await expect(dock).toBeHidden();
});

test("a page that loads while a request waits answers it from the dock", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const { thread, item } = waitingOn(
    await recorded("claude-bash-approval"),
    "it-4",
  );
  const params = approvalOf(thread, item);
  const task = await tasks.create("re-angelia", "claude", daemon.id);
  threads.set(task.id, thread);
  // The request goes out before the page loads, and the test's own task
  // driver answers it with method not found.
  daemon.request("approval/request", params, "da-1", task.id);
  await expect
    .poll(() => daemon.answers.filter((answer) => answer.id === "da-1"))
    .toHaveLength(1);
  expect(daemon.answers[0]?.error?.code).toBe(-32601);
  // A client that reads the thread receives each request of it that still
  // waits, under the same id, as the real daemon sends it under ADR 0089.
  const readers: string[] = [];
  daemon.handle("thread/read", (_params, { thread: id }, client) => {
    if (id === task.id && client !== undefined) {
      readers.push(client);
      daemon.request("approval/request", params, "da-1", task.id, client);
    }
    return { ...(threads.get(id ?? "") ?? { turns: [] }), id };
  });
  const dock = await showTask(page, task);

  const card = dock.getByRole("region", { name: "Approval needed" });
  await expect(card.getByLabel("Call", { exact: true })).toHaveText("ls");
  await card.getByRole("button", { name: "Approve" }).click();
  const answer = await daemon.answer("da-1");
  expect(answer.result).toEqual({ option: "allow", scope: { type: "once" } });
  expect(readers).toContain(answer.routing.client);
  await expect(dock).toBeHidden();
});

test("the scopes and the shortcuts create task and repository rules", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const full = await recorded("claude-write-edit");
  const write = waitingOn(full, "it-4");
  const writeParams = approvalOf(write.thread, write.item);
  const { task, dock } = await openTask(
    page,
    { tasks, daemon, threads },
    write.thread,
  );
  daemon.request("approval/request", writeParams, "da-1", task.id);
  const card = dock.getByRole("region", { name: "Approval needed" });
  await expect(card.getByLabel("Call", { exact: true })).toHaveText("notes.md");

  // This file, until the task ends, approved with its shortcut.
  await card.getByRole("radio", { name: "This file notes.md" }).check();
  await expect(
    card.getByText(
      "Saved as a rule for this file notes.md until this task ends.",
    ),
  ).toBeVisible();
  await page.keyboard.press("Alt+Y");
  const first = await daemon.answer("da-1");
  expect(first.result).toEqual({
    option: "allow",
    scope: {
      type: "task",
      target: { type: "file", tool: "Write", path: "notes.md" },
    },
  });
  report(daemon, task, writeParams, first);
  await expect(dock).toBeHidden();
  await expect.poll(() => tasks.rules()).toHaveLength(1);
  const [taskRule] = await tasks.rules();
  expect(taskRule).toMatchObject({
    task: task.id,
    effect: "allow",
    scope: {
      type: "task",
      target: { type: "file", tool: "Write", path: "notes.md" },
    },
  });

  // The directory, remembered for the repository, chosen and denied from
  // the keyboard. The next scope steps from Once through each target in the
  // task and then in the repository.
  const edit = waitingOn(full, "it-6");
  const editParams = approvalOf(edit.thread, edit.item);
  daemon.request("approval/request", editParams, "da-2", task.id);
  await expect(card.getByText("Edit", { exact: true })).toBeVisible();
  for (let step = 0; step < 4; step++) await page.keyboard.press("Alt+O");
  await expect(
    card.getByRole("radio", { name: "This directory the workspace" }),
  ).toBeChecked();
  await expect(
    card.getByRole("checkbox", { name: "Remember in this repository" }),
  ).toBeChecked();
  await expect(
    card.getByText(
      "Saved as a rule for this directory the workspace in every task of yours in this repository.",
    ),
  ).toBeVisible();
  await page.keyboard.press("Alt+X");
  const second = await daemon.answer("da-2");
  expect(second.result).toEqual({
    option: "deny",
    scope: {
      type: "repository",
      target: { type: "directory", tool: "Edit", path: "." },
    },
  });
  report(daemon, task, editParams, second);
  await expect(dock).toBeHidden();
  await expect.poll(() => tasks.rules()).toHaveLength(2);
  expect((await tasks.rules())[1]).toMatchObject({
    effect: "reject",
    scope: {
      type: "repository",
      target: { type: "directory", tool: "Edit", path: "." },
    },
  });
});

test("a request answered elsewhere leaves the dock", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const { thread, item } = waitingOn(
    await recorded("claude-bash-approval"),
    "it-4",
  );
  const params = approvalOf(thread, item);
  const { task, dock } = await openTask(
    page,
    { tasks, daemon, threads },
    thread,
  );
  daemon.request("approval/request", params, "da-1", task.id);
  await expect(
    dock.getByRole("region", { name: "Approval needed" }),
  ).toBeVisible();
  daemon.notify(
    "item/updated",
    {
      turn: params.turn,
      item: {
        ...item,
        status: "completed",
        content: {
          ...item.content,
          decision: { option: "allow", scope: { type: "once" } },
        },
      },
    },
    task.id,
  );
  await expect(dock).toBeHidden();
  expect(daemon.answers.filter((answer) => answer.error === undefined)).toEqual(
    [],
  );
});

test("a recorded question takes the user's own words", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const full = await recorded("claude-ask-user-question");
  const asked = (full.turns ?? [])
    .flatMap((turn) => turn.items ?? [])
    .find((item) => item.content.type === "ask_form");
  const { thread, item } = waitingOn(full, asked?.id ?? "");
  if (item.content.type !== "ask_form") throw new Error("no ask form");
  const params: AskParams = {
    item: item.id,
    turn: (thread.turns ?? []).at(-1)?.id ?? "",
    questions: item.content.questions,
  };
  const { task, dock } = await openTask(
    page,
    { tasks, daemon, threads },
    thread,
  );
  daemon.request("ask/request", params, "da-1", task.id);

  const card = dock.getByRole("region", { name: "Question from the agent" });
  const question = card.getByRole("group", {
    name: "Database Which database should the service use?",
  });
  await expect(question).toBeVisible();
  await expect(
    question.getByText("One file next to the service"),
  ).toBeVisible();
  await expect(
    question.getByRole("radio", { name: /SQLite/ }),
  ).not.toBeChecked();
  await expect(question.getByLabel("Your own answer")).toBeHidden();
  await question.getByRole("radio", { name: "Other" }).check();
  await question.getByLabel("Your own answer").fill("DuckDB");
  await question.getByLabel("Your own answer").press("Enter");
  expect((await daemon.answer("da-1")).result).toEqual({
    answers: [{ question: "q1", choices: [], text: "DuckDB" }],
  });
  await expect(dock).toBeHidden();
});

/** A form of each kind of question, with the agent's recommendations. */
const QUESTIONS: Question[] = [
  {
    id: "q1",
    header: "Database",
    text: "Which database should the service use?",
    choices: [
      {
        id: "c1",
        label: "SQLite",
        description: "One file next to the service",
      },
      { id: "c2", label: "Postgres", description: "A separate server" },
    ],
    recommended: ["c2"],
    free_text: true,
  },
  {
    id: "q2",
    text: "Which checks should run?",
    choices: [
      { id: "lint", label: "Lint" },
      { id: "test", label: "Test" },
      { id: "e2e", label: "Browser tests" },
    ],
    multiple: true,
    recommended: ["lint", "test"],
  },
  { id: "q3", text: "Name the service.", free_text: true },
];

test("single choice, multiple choice and text questions start from the recommendation", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const { task, dock } = await openTask(page, { tasks, daemon, threads });
  daemon.request(
    "ask/request",
    { item: "it-2", turn: "tu-1", questions: QUESTIONS } satisfies AskParams,
    "da-1",
    task.id,
  );
  const card = dock.getByRole("region", {
    name: "3 questions from the agent",
  });
  const database = card.getByRole("group", { name: /Which database/ });
  const checks = card.getByRole("group", { name: "Which checks should run?" });
  const name = card.getByRole("group", { name: "Name the service." });

  await expect(database.getByRole("radio", { name: /Postgres/ })).toBeChecked();
  await expect(database.getByText("Recommended")).toHaveCount(1);
  await expect(
    database.locator(".question-choice", { hasText: "Postgres" }),
  ).toContainText("Recommended");
  await expect(checks.getByRole("checkbox", { name: /Lint/ })).toBeChecked();
  await expect(checks.getByRole("checkbox", { name: /Test/ })).toBeChecked();
  await expect(
    checks.getByRole("checkbox", { name: "Browser tests" }),
  ).not.toBeChecked();

  await database.getByRole("radio", { name: /SQLite/ }).check();
  await checks.getByRole("checkbox", { name: /Lint/ }).uncheck();
  await checks.getByRole("checkbox", { name: "Browser tests" }).check();
  await name.getByLabel("Answer").fill("ledger");
  await expect(
    card.getByRole("button", { name: "Answer", exact: true }),
  ).toHaveAttribute("aria-keyshortcuts", "Alt+Enter");
  await page.keyboard.press("Alt+Enter");
  expect((await daemon.answer("da-1")).result).toEqual({
    answers: [
      { question: "q1", choices: ["c1"] },
      { question: "q2", choices: ["test", "e2e"] },
      { question: "q3", choices: [], text: "ledger" },
    ],
  });
  await expect(dock).toBeHidden();

  // Skip leaves every question to the agent.
  daemon.request(
    "ask/request",
    { item: "it-3", turn: "tu-1", questions: QUESTIONS } satisfies AskParams,
    "da-2",
    task.id,
  );
  await expect(card).toBeVisible();
  await page.keyboard.press("Alt+Shift+Enter");
  expect((await daemon.answer("da-2")).result).toEqual({ answers: [] });
  await expect(dock).toBeHidden();
});

// The composer's Build and Plan only switch, model menu and thinking level,
// and Settings, Models and agents, under ADR 0060 and ADR 0092. The fake
// daemon answers `harness/list` with Claude Code as ADR 0083 reports it, a
// Codex whose models name a default level, and a harness with no controls.
import type { Page } from "@playwright/test";
import type { Harness, Task, TaskState, Thread } from "@angelia/protocol";

import { FakeDaemon } from "./daemon.ts";
import { expect, logIn, test as base } from "./fixtures.ts";
import { TaskDriver } from "./tasks.ts";

const WORKSPACE = "/state/ws";

const EFFORTS = ["low", "medium", "high", "xhigh", "max"].map((id) => ({
  id,
  name: id,
}));

const CLAUDE: Harness = {
  agent: "claude",
  name: "Claude Code",
  ready: true,
  models: [
    { id: "claude-fable-5-2", name: "Fable 5.2", levels: EFFORTS },
    {
      id: "claude-opus-5-6",
      name: "Opus 5.6",
      default: true,
      levels: EFFORTS,
    },
    { id: "claude-sonnet-5-6", name: "Sonnet 5.6", levels: EFFORTS },
    { id: "claude-haiku-5-5", name: "Haiku 5.5", levels: EFFORTS },
  ],
  modes: ["build", "plan"],
};

const codex = (levels = ["low", "medium", "high"]): Harness => ({
  agent: "codex",
  name: "Codex",
  ready: true,
  models: [
    {
      id: "gpt-5.5-codex",
      name: "GPT-5.5 Codex",
      default: true,
      levels: levels.map((id) => ({ id, name: id })),
      default_level: "medium",
    },
    {
      id: "gpt-5.5-mini",
      name: "GPT-5.5 Mini",
      levels: [{ id: "low", name: "low" }],
      default_level: "low",
    },
    { id: "gpt-old", name: "GPT Old", hidden: true },
  ],
  modes: ["build", "plan"],
});

const BARE: Harness = {
  agent: "acp",
  name: "Other agent",
  ready: false,
  error: "no binary",
};

interface Fixtures {
  tasks: TaskDriver;
  daemon: FakeDaemon;
  threads: Map<string, Thread>;
  harnesses: { list: Harness[] };
}

const test = base.extend<Fixtures>({
  tasks: async ({ coordinator }, use) => {
    await coordinator.bootstrapOwner();
    const driver = await TaskDriver.connect(coordinator);
    await use(driver);
    driver.close();
  },
  // eslint-disable-next-line no-empty-pattern
  threads: async ({}, use) => {
    await use(new Map());
  },
  // eslint-disable-next-line no-empty-pattern
  harnesses: async ({}, use) => {
    await use({ list: [CLAUDE, codex(), BARE] });
  },
  daemon: async ({ coordinator, tasks, threads, harnesses }, use) => {
    const daemon = await FakeDaemon.enroll(coordinator, "dev-01");
    daemon
      .handle("repository/list", () => ({
        repositories: [{ id: "re-angelia", path: "/src/angelia", vcs: "jj" }],
      }))
      .handle("harness/list", () => ({ harnesses: harnesses.list }))
      .handle("thread/read", (_params, { thread }) => ({
        ...(threads.get(thread ?? "") ?? { turns: [] }),
        id: thread,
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
      .handle("turn/start", () => ({ turn: "tu-1" }));
    await daemon.connect();
    await tasks.reachable(daemon.id);
    await use(daemon);
    daemon.close();
  },
});

const PATH: Partial<Record<TaskState, TaskState[]>> = {
  running: ["preparing", "running"],
  review: ["preparing", "running", "review"],
};

/** Opens a task of `agent` in `state`, logging in first unless `loggedIn`. */
async function openTask(
  page: Page,
  { tasks, daemon, threads }: Pick<Fixtures, "tasks" | "daemon" | "threads">,
  agent: string,
  options: { thread?: Thread; loggedIn?: boolean } = {},
): Promise<Task> {
  const created = await tasks.create("re-angelia", agent, daemon.id);
  const task = await tasks.move(daemon, created, ...(PATH.running ?? []));
  if (options.thread !== undefined) threads.set(task.id, options.thread);
  if (options.loggedIn !== true) await logIn(page);
  await page
    .getByRole("navigation", { name: "Sessions" })
    .locator(`a[href$="/tasks/${task.id}"]`)
    .click();
  await expect(page.getByRole("region", { name: "Chat" })).toBeVisible();
  return task;
}

function composer(page: Page) {
  return page.getByRole("form", { name: "Composer" });
}

function startsOn(daemon: FakeDaemon, thread: string) {
  return daemon.received.filter(
    (call) => call.method === "turn/start" && call.thread === thread,
  );
}

test("each control shows only where the harness reports it", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  await openTask(page, { tasks, daemon, threads }, "claude");
  const mode = composer(page).getByRole("group", { name: "Mode" });
  await expect(mode.getByRole("button")).toHaveText(["Build", "Plan only"]);
  await expect(mode.getByRole("button", { name: "Build" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  const model = composer(page).getByLabel("Model");
  await expect(model.locator("option")).toHaveText([
    "Fable 5.2",
    "Opus 5.6",
    "Sonnet 5.6",
    "Haiku 5.5",
  ]);
  await expect(model).toHaveValue("claude-opus-5-6");
  await expect(model.locator("optgroup")).toHaveAttribute(
    "label",
    "Claude Code",
  );
  // Claude Code names no default level, so none is marked.
  const thinking = composer(page).getByLabel("Thinking");
  await expect(thinking.locator("option")).toHaveText([
    "Harness default",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
  ]);
  await expect(thinking).toHaveValue("");

  // Codex marks each model's default level, and a hidden model stays out.
  await openTask(page, { tasks, daemon, threads }, "codex", {
    loggedIn: true,
  });
  await expect(model.locator("option")).toHaveText([
    "GPT-5.5 Codex",
    "GPT-5.5 Mini",
  ]);
  await expect(thinking.locator("option")).toHaveText([
    "low",
    "medium (default)",
    "high",
  ]);
  await expect(thinking).toHaveValue("medium");
  await thinking.selectOption("high");
  // A model without the level moves to its own default.
  await model.selectOption({ label: "GPT-5.5 Mini" });
  await expect(thinking.locator("option")).toHaveText(["low (default)"]);
  await expect(thinking).toHaveValue("low");

  // A harness that reports no models, levels or modes shows no control.
  await openTask(page, { tasks, daemon, threads }, "acp", { loggedIn: true });
  await expect(composer(page).getByRole("textbox")).toBeVisible();
  await expect(mode).toHaveCount(0);
  await expect(model).toHaveCount(0);
  await expect(thinking).toHaveCount(0);
});

test("a prompt carries the choice, and Alt+M switches to Plan only", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  const task = await openTask(page, { tasks, daemon, threads }, "claude", {
    thread: { id: "", model: "claude-opus-5-6", turns: [] },
  });
  const field = composer(page).getByRole("textbox", {
    name: "Message the agent",
  });

  // Nothing the user left alone goes out.
  await field.fill("First.");
  await field.press("Enter");
  await expect(field).toHaveValue("");
  expect(startsOn(daemon, task.id).at(-1)?.params).toEqual({
    text: "First.",
    agent: "claude",
  });

  await composer(page).getByLabel("Thinking").selectOption("max");
  // Every Claude Code model advertises `max`, so the level stays.
  await composer(page).getByLabel("Model").selectOption({ label: "Haiku 5.5" });
  await expect(composer(page).getByLabel("Thinking")).toHaveValue("max");
  await field.focus();
  await page.keyboard.press("Alt+M");
  const plan = composer(page).getByRole("button", { name: "Plan only" });
  await expect(plan).toHaveAttribute("aria-pressed", "true");
  await expect(plan).toHaveAttribute("aria-keyshortcuts", "Alt+M");

  await field.fill("Plan the refactor.");
  await field.press("Enter");
  await expect(field).toHaveValue("");
  expect(startsOn(daemon, task.id).at(-1)?.params).toEqual({
    text: "Plan the refactor.",
    agent: "claude",
    model: "claude-haiku-5-5",
    thinking: "max",
    mode: "plan",
  });

  await page.keyboard.press("Alt+M");
  await expect(
    composer(page).getByRole("button", { name: "Build" }),
  ).toHaveAttribute("aria-pressed", "true");
});

test("the model menu lists the models Settings keeps", async ({
  page,
  tasks,
  daemon,
  threads,
}) => {
  await logIn(page);
  await page.getByRole("link", { name: "Settings" }).click();
  await page
    .getByRole("navigation", { name: "Settings" })
    .getByRole("link", { name: "Models and agents" })
    .click();
  await expect(page).toHaveURL(/\/settings\/models$/);
  const settings = page.getByRole("region", { name: "Models and agents" });

  const harnesses = settings.getByRole("region", { name: "Harnesses" });
  await expect(harnesses.getByRole("listitem")).toHaveText([
    /Claude Code.*Ready on dev-01/,
    /Codex.*Ready on dev-01/,
    /Other agent.*Not ready on dev-01\. no binary/,
  ]);

  const menu = settings.getByRole("group", {
    name: "Models in the composer menu",
  });
  const claude = menu.getByRole("group", { name: "Claude Code" });
  await expect(claude.getByRole("checkbox")).toHaveCount(4);
  for (const box of await claude.getByRole("checkbox").all())
    await expect(box).toBeChecked();
  await expect(
    menu.getByRole("checkbox", { name: /GPT Old/ }),
  ).not.toBeChecked();
  await claude.getByRole("checkbox", { name: /Fable 5\.2/ }).uncheck();
  await claude.getByRole("checkbox", { name: /Sonnet 5\.6/ }).uncheck();
  expect(
    await page.evaluate(() => localStorage.getItem("angelia.composer_models")),
  ).toBe(
    JSON.stringify([
      { harness: "claude", model: "claude-opus-5-6" },
      { harness: "claude", model: "claude-haiku-5-5" },
      { harness: "codex", model: "gpt-5.5-codex" },
      { harness: "codex", model: "gpt-5.5-mini" },
    ]),
  );

  // The menu keeps the model the task runs on, which the filter leaves out.
  await page.getByRole("link", { name: "Back to sessions" }).click();
  await openTask(page, { tasks, daemon, threads }, "claude", {
    loggedIn: true,
    thread: { id: "", model: "claude-sonnet-5-6", turns: [] },
  });
  const model = composer(page).getByLabel("Model");
  await expect(model.locator("option")).toHaveText([
    "Opus 5.6",
    "Sonnet 5.6",
    "Haiku 5.5",
  ]);
  await expect(model).toHaveValue("claude-sonnet-5-6");

  await page.getByRole("link", { name: "Settings" }).click();
  await page.getByRole("link", { name: "Models and agents" }).click();
  await menu.getByRole("button", { name: "List every model" }).click();
  await expect(
    claude.getByRole("checkbox", { name: /Fable 5\.2/ }),
  ).toBeChecked();
  expect(
    await page.evaluate(() => localStorage.getItem("angelia.composer_models")),
  ).toBeNull();
});

/** Creates a task from the new task form and waits for its agent to start. */
async function createTask(page: Page, prompt: string): Promise<string> {
  await page.goto("/new");
  const form = page.getByRole("region", { name: "New task" });
  await expect(form.getByLabel("Repository").locator("option")).toHaveCount(1);
  await form.getByLabel("Prompt").fill(prompt);
  await form.getByRole("button", { name: "Create task" }).click();
  await expect(page).toHaveURL(/\/tasks\/[^/]+$/);
  await expect(page.getByRole("region", { name: "Preparation" })).toContainText(
    "Started",
  );
  return page.url().split("/").at(-1) ?? "";
}

test("a new task's first turn takes the defaults of Settings", async ({
  page,
  daemon,
  harnesses,
}) => {
  await logIn(page);
  await page.goto("/settings/models");
  const settings = page.getByRole("region", { name: "New tasks" });
  await expect(settings.getByLabel("Model").locator("optgroup")).toHaveCount(2);
  await settings.getByLabel("Model").selectOption({ label: "Haiku 5.5" });
  // The levels are the chosen model's, by the harness's ids.
  const thinking = settings.getByLabel("Thinking");
  await expect(thinking.locator("option")).toHaveText([
    "The model's default",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
  ]);
  await thinking.selectOption("xhigh");
  await settings.getByRole("button", { name: "Plan only" }).click();

  const first = await createTask(page, "Map the modules.");
  expect(startsOn(daemon, first)[0]?.params).toEqual({
    text: "Map the modules.",
    agent: "claude",
    model: "claude-haiku-5-5",
    thinking: "xhigh",
    mode: "plan",
  });

  // With Codex chosen, a stored level the model stops advertising gives
  // way to the model's default.
  await page.goto("/settings/models");
  await settings.getByLabel("Agent").selectOption({ label: "Codex" });
  await settings.getByLabel("Model").selectOption({ label: "GPT-5.5 Codex" });
  await expect(thinking.locator("option")).toHaveText([
    "The model's default",
    "low",
    "medium (default)",
    "high",
  ]);
  await thinking.selectOption("high");
  await settings.getByRole("button", { name: "Build" }).click();
  harnesses.list = [CLAUDE, codex(["low", "medium"])];
  await page.reload();
  await expect(
    page.getByRole("region", { name: "Harnesses" }).getByRole("listitem"),
  ).toHaveCount(2);

  await page.goto("/new");
  await expect(
    page.getByRole("region", { name: "New task" }).getByLabel("Agent"),
  ).toHaveValue("codex");
  const second = await createTask(page, "Add the changelog.");
  expect(startsOn(daemon, second)[0]?.params).toEqual({
    text: "Add the changelog.",
    agent: "codex",
    model: "gpt-5.5-codex",
    thinking: "medium",
  });
});

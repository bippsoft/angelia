// The Land action of the review view under ADR 0090. The first test runs a
// real daemon and the fake agent of ADR 0040 on a host whose repository has
// a bare `origin`. The page runs under the desktop stand-in of `desktop.ts`,
// reads the target's tip with `landing/target`, and starts the landing with
// `landing/start`. The daemon builds the commit and sends `signing/request`,
// which the coordinator relays to native connections alone under ADR 0072.
// A native connection of the test receives it and never answers, and the
// test hands it to the page as the app's socket would. The signature itself
// is the manual step on the desktop app.
//
// The other test runs the web client against the fake daemon, which
// refuses the first committer with -32011 and reports the landing's states.
import { writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

import type { Locator, Page } from "@playwright/test";
import type { Task } from "@angelia/protocol";

import type { Coordinator } from "./coordinator.ts";
import { FakeDaemon, Refusal } from "./daemon.ts";
import { deliver, installDesktop } from "./desktop.ts";
import { expect, logIn, test as base } from "./fixtures.ts";
import { Host } from "./host.ts";
import { ownerToken, TaskDriver } from "./tasks.ts";

const TRANSCRIPT = resolve(import.meta.dirname, "transcripts/land.toml");
const TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const TIP = "c".repeat(40);
const DEV_TIP = "d".repeat(40);
const NONCE = "0123456789abcdef0123456789abcdef";

interface Envelope {
  routing: Record<string, unknown>;
  payload: {
    id?: unknown;
    method?: string;
    params?: Record<string, unknown>;
  };
}

const NodeWebSocket = WebSocket as unknown as new (
  url: string,
  init: { headers: Record<string, string> },
) => WebSocket;

/**
 * A native connection of the owner, with a bearer token and no `Origin`,
 * which is the only kind `signing/request` reaches. It answers nothing, so a
 * request it receives stays open on the daemon.
 */
async function nativeConnection(coordinator: Coordinator) {
  const token = await ownerToken(coordinator);
  const socket = new NodeWebSocket(
    `${coordinator.url.replace(/^http/, "ws")}/api/v1/ws`,
    { headers: { authorization: `Bearer ${token}` } },
  );
  const received: Envelope[] = [];
  socket.onmessage = (event) =>
    received.push(JSON.parse(String(event.data)) as Envelope);
  await new Promise<void>((opened, failed) => {
    socket.onopen = () => opened();
    socket.onerror = () => failed(new Error("the native socket did not open"));
  });
  return {
    /** The first `signing/request` received, once one arrives. */
    async signingRequest(): Promise<Envelope> {
      const find = () =>
        received.find(({ payload }) => payload.method === "signing/request");
      await expect.poll(find, { timeout: 30_000 }).toBeDefined();
      return find() as Envelope;
    },
    close: () => socket.close(1000, ""),
  };
}

/** The value of a fact of the Land form, by its term. */
function fact(form: Locator, term: string): Locator {
  return form.locator(`dt:text-is("${term}") + dd`);
}

const hostTest = base.extend<{ host: Host }>({
  host: async ({ coordinator }, use, testInfo) => {
    await coordinator.bootstrapOwner();
    const host = await Host.create(TRANSCRIPT, "dev-01", { remote: true });
    try {
      await host.start(coordinator);
      await use(host);
    } finally {
      await host.dispose();
      if (testInfo.status !== testInfo.expectedStatus) {
        await testInfo.attach("daemon.log", {
          body: host.log,
          contentType: "text/plain",
        });
        console.error(`daemon log of "${testInfo.title}":\n${host.log}`);
      }
    }
  },
});

hostTest.describe("desktop", () => {
  // The daemon builds a git worktree, runs direnv and starts the fake agent,
  // which on a loaded host takes longer than the default minute.
  hostTest.setTimeout(180_000);
  hostTest.beforeEach(async ({ page }) => installDesktop(page));

  hostTest(
    "Land sends the diff's tree onto the target's tip and the signing request reaches the app",
    async ({ page, coordinator, host }) => {
      const signer = await nativeConnection(coordinator);
      try {
        await logIn(page);
        await page
          .getByRole("navigation", { name: "Sessions" })
          .getByRole("link", { name: "New task" })
          .click();
        const form = page.getByRole("region", { name: "New task" });
        await expect(
          form
            .getByLabel("Repository")
            .locator("option", { hasText: host.repository }),
        ).toHaveCount(1);
        await form.getByLabel("Prompt").fill("Add notes.md.");
        await form.getByRole("button", { name: "Create task" }).click();
        await expect(page).toHaveURL(/\/tasks\/[^/]+$/);
        const task = page.url().split("/").at(-1) ?? "";

        await page
          .getByRole("region", { name: "Preparation" })
          .getByRole("button", { name: "Approve and continue" })
          .click({ timeout: 60_000 });
        await expect(
          page
            .getByRole("region", { name: "Chat" })
            .getByText("Added notes.md."),
        ).toBeVisible({ timeout: 60_000 });
        await writeFile(
          join(host.workspace(task), "notes.md"),
          "# Notes\n\nFirst entry.\n",
        );

        await page
          .getByRole("navigation", { name: "Views" })
          .getByRole("link", { name: "Review" })
          .click();
        const review = page.getByRole("region", { name: "Review" });
        await expect(review.getByText("1 file", { exact: true })).toBeVisible({
          timeout: 30_000,
        });
        // The result of the turn moved the task to review, which enables Land.
        const land = review.getByRole("button", { name: "Land", exact: true });
        await expect(land).toBeEnabled({ timeout: 30_000 });
        await land.click();

        // The form shows what it sends, with the tip `origin` holds.
        const tip = await host.remoteTip();
        const sheet = review.getByRole("form", { name: "Land" });
        await expect(sheet.getByLabel("Target")).toHaveValue("refs/heads/main");
        await expect(fact(sheet, "Parent")).toHaveText(tip, {
          timeout: 30_000,
        });
        const tree = (await fact(sheet, "Tree").textContent()) ?? "";
        expect(tree).toMatch(/^[0-9a-f]{40}$/);
        await expect(
          sheet.getByText(/must be a user ID of the OpenPGP key/),
        ).toBeVisible();

        await sheet.getByLabel("Committer name").fill("Ada Lovelace");
        await sheet.getByLabel("Committer email").fill("ada@example.org");
        await sheet.getByLabel("Message").fill("Add notes.");
        await sheet.getByRole("button", { name: "Start the landing" }).click();
        await expect(sheet.getByRole("status")).toContainText(
          "The daemon sent the signing request",
        );

        // The daemon built the payload from exactly those fields.
        const request = await signer.signingRequest();
        const params = request.payload.params as {
          binding: Record<string, string>;
          payload: string;
          committer: Record<string, unknown>;
        };
        expect(params.binding.task).toBe(task);
        expect(params.binding.target).toBe("refs/heads/main");
        expect(params.binding.parent).toBe(tip);
        expect(params.payload).toMatch(
          new RegExp(
            `^tree ${tree}\nparent ${tip}\nauthor Ada Lovelace <ada@example.org> \\d+ [+-]\\d{4}\ncommitter Ada Lovelace <ada@example.org> \\d+ [+-]\\d{4}\n\nAdd notes.\n$`,
          ),
        );
        expect(params.committer).toMatchObject({
          name: "Ada Lovelace",
          email: "ada@example.org",
        });

        // Handed to the app, the request opens the signing screen, which
        // reads the diff of the payload's tree from the daemon.
        await deliver(page, request);
        await sheet.getByRole("link", { name: "Review and sign" }).click();
        const screen = page.getByRole("region", {
          name: /^Sign and land on main/,
        });
        await expect(
          screen.locator(".fact").filter({ hasText: /^Parent/ }),
        ).toContainText(tip);
        await expect(screen.getByLabel("notes.md")).toContainText(
          "First entry.",
          {
            timeout: 30_000,
          },
        );

        // The committer is kept for the next landing, after a reload.
        await page.goto(`/tasks/${task}/review`);
        await review.getByRole("button", { name: "Land", exact: true }).click();
        await expect(sheet.getByLabel("Committer email")).toHaveValue(
          "ada@example.org",
        );
      } finally {
        signer.close();
      }
    },
  );
});

const test = base.extend<{
  tasks: TaskDriver;
  daemon: FakeDaemon;
  starts: Record<string, unknown>[];
}>({
  tasks: async ({ coordinator }, use) => {
    await coordinator.bootstrapOwner();
    const driver = await TaskDriver.connect(coordinator);
    await use(driver);
    driver.close();
  },
  // Playwright reads a fixture's dependencies from its first parameter, so
  // one without any takes an empty pattern.
  // eslint-disable-next-line no-empty-pattern
  starts: async ({}, use) => {
    await use([]);
  },
  daemon: async ({ coordinator, tasks, starts }, use) => {
    const daemon = await FakeDaemon.enroll(coordinator, "dev-01");
    daemon
      .handle("repository/list", () => ({
        repositories: [{ id: "re-angelia", path: "/src/angelia", vcs: "git" }],
      }))
      .handle("thread/read", (_params, { thread }) => ({
        id: thread,
        turns: [],
      }))
      .handle("workspace/diff", (params) => ({
        task: params.task,
        base: TIP,
        tree: TREE,
        files: 1,
        added: 1,
        removed: 0,
        changes: [
          {
            path: "notes.md",
            change: "add",
            diff: "@@ -0,0 +1 @@\n+# Notes\n",
            added: 1,
            removed: 0,
          },
        ],
      }))
      .handle("review/read", (params) => ({
        task: params.task,
        revision: 0,
        comments: [],
      }))
      .handle("landing/target", (params) =>
        params.target === "refs/heads/dev"
          ? { target: "refs/heads/dev", parent: DEV_TIP }
          : { target: "refs/heads/main", parent: TIP },
      )
      .handle("landing/start", (params) => {
        starts.push(params);
        const committer = params.committer as { email: string };
        if (committer.email !== "ada@example.org")
          throw new Refusal(
            -32011,
            `the committer email ${committer.email} is not a user ID of any key in the signers file, so no signature could land the commit`,
          );
        return {
          nonce: NONCE,
          tenant: daemon.tenant,
          repository: "re-angelia",
          task: params.task,
          target: params.target,
          parent: params.parent,
        };
      });
    await daemon.connect();
    await tasks.reachable(daemon.id);
    await use(daemon);
    daemon.close();
  },
});

async function openReview(
  page: Page,
  tasks: TaskDriver,
  daemon: FakeDaemon,
): Promise<{ task: Task; review: Locator }> {
  const created = await tasks.create("re-angelia", "claude", daemon.id);
  const task = await tasks.move(
    daemon,
    created,
    "preparing",
    "running",
    "review",
  );
  await logIn(page);
  await page.goto(`/tasks/${task.id}/review`);
  const review = page.getByRole("region", { name: "Review" });
  await expect(review.getByText("1 file", { exact: true })).toBeVisible();
  return { task, review };
}

test("the web client starts a landing, shows a refused committer and follows the task", async ({
  page,
  tasks,
  daemon,
  starts,
}) => {
  const { task, review } = await openReview(page, tasks, daemon);
  await page.keyboard.press("l");
  const sheet = review.getByRole("form", { name: "Land" });
  await expect(fact(sheet, "Tree")).toHaveText(TREE);
  await expect(fact(sheet, "Parent")).toHaveText(TIP);
  const start = sheet.getByRole("button", { name: "Start the landing" });
  await expect(start).toBeDisabled();
  await expect(
    sheet.getByRole("list", { name: "Before landing" }),
  ).toContainText("The committer needs a name.");

  // Another branch needs its own tip before it can be the target.
  await sheet.getByLabel("Target").fill("refs/heads/dev");
  await expect(
    sheet.getByRole("list", { name: "Before landing" }),
  ).toContainText("Read the tip of refs/heads/dev before landing on it.");
  await sheet.getByRole("button", { name: "Read the tip" }).click();
  await expect(fact(sheet, "Parent")).toHaveText(DEV_TIP);

  // A committer email the signing keys lack is refused with the reason.
  await sheet.getByLabel("Committer name").fill("Ada Lovelace");
  await sheet.getByLabel("Committer email").fill("ada@elsewhere.org");
  await sheet.getByLabel("The author is the committer").uncheck();
  await sheet.getByLabel("Author name").fill("Grace Hopper");
  await sheet.getByLabel("Author email").fill("grace@example.org");
  await sheet.getByLabel("Message").fill("Add notes.\n\nStart the notes.\n");
  await start.click();
  await expect(sheet.getByRole("alert")).toContainText(
    "The daemon refused the committer, since the committer email ada@elsewhere.org is not a user ID of any key in the signers file",
  );

  await sheet.getByLabel("Committer email").fill("ada@example.org");
  await start.click();
  await expect(sheet.getByRole("status")).toContainText(
    "Sign it in the Angelia desktop app, since the web client cannot sign.",
  );
  expect(starts).toHaveLength(2);
  expect(starts[1]).toEqual({
    task: task.id,
    tree: TREE,
    target: "refs/heads/dev",
    parent: DEV_TIP,
    author: expect.objectContaining({
      name: "Grace Hopper",
      email: "grace@example.org",
    }),
    committer: expect.objectContaining({
      name: "Ada Lovelace",
      email: "ada@example.org",
    }),
    message: "Add notes.\n\nStart the notes.\n",
  });
  const { author, committer } = starts[1] as {
    author: { seconds: number; offset: number };
    committer: { seconds: number; offset: number };
  };
  expect(author).toEqual(
    expect.objectContaining({ seconds: committer.seconds }),
  );
  expect(author.offset).toBe(committer.offset);

  // The review view follows the task through its landing.
  const state = review
    .getByRole("status")
    .filter({ hasText: /daemon verified|landed/ });
  daemon.notify("task/report", { task: task.id, state: "landing" });
  await expect(state).toHaveText(
    "The daemon verified the signature and lands the commit.",
  );
  await expect(
    review.getByRole("button", { name: "Land", exact: true }),
  ).toBeEnabled();
  await sheet.getByRole("button", { name: "Close" }).click();
  await expect(
    review.getByRole("button", { name: "Land", exact: true }),
  ).toBeDisabled();
  daemon.notify("task/report", {
    task: task.id,
    state: "landed",
    landed: {
      repository: "re-angelia",
      target: "refs/heads/dev",
      commit: "e".repeat(40),
      signer: "F".repeat(40),
    },
  });
  await expect(state).toHaveText("The task landed.");

  // The committer is kept on this device for the next landing.
  await page.reload();
  await expect(review.getByText("1 file", { exact: true })).toBeVisible();
  expect(
    await page.evaluate(() => localStorage.getItem("angelia.committer")),
  ).toBe(JSON.stringify({ name: "Ada Lovelace", email: "ada@example.org" }));
});

test("a stopped landing shows its reason in the review view", async ({
  page,
  tasks,
  daemon,
}) => {
  const { task, review } = await openReview(page, tasks, daemon);
  await tasks.move(daemon, task, "landing");
  daemon.notify("task/report", {
    task: task.id,
    state: "review",
    stopped: {
      code: "signature_rejected",
      message:
        "the committer email ada@example.org is not a user ID of the signing key",
    },
  });
  await expect(
    review.getByRole("status", { name: "The signature was rejected" }),
  ).toContainText("is not a user ID of the signing key");
  await expect(
    review.getByRole("button", { name: "Land", exact: true }),
  ).toBeEnabled();
});

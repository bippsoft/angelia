// The first slice of ADR 0028 in the browser, against a real coordinator, a
// real daemon and the fake agent of ADR 0040 in place of `claude`. The other
// specs answer the daemon's side from TypeScript, and this one runs the
// daemon's own workspace, environment, Claude adapter, permission prompt
// tool, diff and review code. The fake agent replays
// `transcripts/prompt-approval-review.toml` and fails the turn on any prompt
// it does not expect.
import { writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

import { expect, logIn, test as base } from "./fixtures.ts";
import { ENVRC, Host } from "./host.ts";

const TRANSCRIPT = resolve(
  import.meta.dirname,
  "transcripts/prompt-approval-review.toml",
);

const test = base.extend<{ host: Host }>({
  host: async ({ coordinator }, use, testInfo) => {
    await coordinator.bootstrapOwner();
    const host = await Host.create(TRANSCRIPT);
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

// The daemon builds a git worktree, runs direnv and starts the fake agent
// twice, which on a loaded host takes longer than the default minute.
test.setTimeout(180_000);

test("a prompt, its approval and a review comment run through the daemon and the fake agent", async ({
  page,
  host,
}) => {
  await logIn(page);
  await page
    .getByRole("navigation", { name: "Sessions" })
    .getByRole("link", { name: "New task" })
    .click();

  // The prompt starts the task, and the daemon asks for the `.envrc` first.
  const form = page.getByRole("region", { name: "New task" });
  await expect(
    form
      .getByLabel("Repository")
      .locator("option", { hasText: host.repository }),
  ).toHaveCount(1);
  await expect(form.getByLabel("Agent")).toHaveValue("claude");
  await form.getByLabel("Prompt").fill("Create notes.md.");
  await form.getByRole("button", { name: "Create task" }).click();
  await expect(page).toHaveURL(/\/tasks\/[^/]+$/);
  const task = page.url().split("/").at(-1) ?? "";
  const workspace = host.workspace(task);

  const preparation = page.getByRole("region", { name: "Preparation" });
  await expect(preparation).toContainText(ENVRC.trim(), { timeout: 60_000 });
  await preparation
    .getByRole("button", { name: "Approve and continue" })
    .click();

  // The Write waits in the dock, and Approve answers the permission prompt.
  const chat = page.getByRole("region", { name: "Chat" });
  await expect(chat.getByText("Create notes.md.")).toBeVisible({
    timeout: 60_000,
  });
  const dock = chat.getByRole("region", { name: "Waiting on you" });
  const card = dock.getByRole("region", { name: "Approval needed" });
  await expect(card).toBeVisible({ timeout: 60_000 });
  await expect(card.getByText("Write", { exact: true })).toBeVisible();
  await expect(card.getByRole("radio", { name: "Once" })).toBeChecked();
  await card.getByRole("button", { name: "Approve" }).click();
  await expect(dock).toBeHidden();
  await expect(chat.getByText("Created notes.md.")).toBeVisible({
    timeout: 30_000,
  });

  // The fake agent runs no tool, so the test writes what the Write named.
  await writeFile(join(workspace, "notes.md"), "# Notes\n\nFirst entry.\n");

  // The review reads the diff from the workspace, and a comment on the new
  // file goes back to the agent as the next prompt.
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("link", { name: "Review" })
    .click();
  const review = page.getByRole("region", { name: "Review" });
  await expect(review.getByText("1 file", { exact: true })).toBeVisible({
    timeout: 30_000,
  });
  const notes = review.getByRole("region", { name: "notes.md", exact: true });
  await notes.locator("td.diff-gutter-insert", { hasText: /^1$/ }).click();
  const comment = notes.getByRole("form", { name: "Comment" });
  await comment
    .getByRole("textbox", { name: "Comment" })
    .fill("Call it Project notes.");
  await comment.getByRole("button", { name: "Keep draft" }).click();
  await expect(review.getByRole("button", { name: /^Send/ })).toHaveText(
    "Send 1",
  );
  await review.getByRole("button", { name: /^Send/ }).click();
  await expect(review.getByRole("status")).toHaveText(
    "Sent 1 comment to the agent. Open the chat",
  );

  // The fake agent answers only the prompt the daemon renders from the
  // comment, so its reply shows that the comment reached it.
  await review.getByRole("link", { name: "Open the chat" }).click();
  await expect(
    chat.getByText("I will retitle notes.md to Project notes."),
  ).toBeVisible({ timeout: 30_000 });
});

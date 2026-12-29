// The review view of ADR 0088 against a real coordinator and the fake
// daemon. The daemon serves `workspace/diff` from the files a test sets, and
// keeps the drafts of ADR 0075 under a revision, refusing a stale save or
// submit with -32009 and the drafts it holds.
import type { Locator, Page } from "@playwright/test";
import type {
  Review,
  ReviewComment,
  Task,
  WorkspaceFileChange,
} from "@angelia/protocol";

import { FakeDaemon, Refusal } from "./daemon.ts";
import { expect, logIn, test as base } from "./fixtures.ts";
import { TaskDriver } from "./tasks.ts";

const TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const BASE = "a".repeat(40);

const MERGE: WorkspaceFileChange = {
  path: "packages/client/src/merge.ts",
  change: "update",
  diff: "@@ -13,4 +13,5 @@\n   for (const task of incoming) {\n     const current = held.get(task.id);\n-    if (!current) {\n+    if (!current || task.revision > current.revision) {\n       held.set(task.id, task);\n+      changed.push(task.id);\n",
  added: 2,
  removed: 1,
};

const TASKS: WorkspaceFileChange = {
  path: "apps/web/src/tasks.ts",
  change: "update",
  diff: "@@ -1,2 +1,2 @@\n-export const LIMIT = 10;\n+export const LIMIT = 20;\n export const NAME = 'tasks';\n",
  added: 1,
  removed: 1,
};

/** The daemon's side of a review, which the tests read and change. */
class Drafts {
  review: Review = { task: "", revision: 0, comments: [] };
  files: WorkspaceFileChange[] = [MERGE, TASKS];
  saves: Record<string, unknown>[] = [];
  submits: Record<string, unknown>[] = [];

  /** Stores comments as another client would, which raises the revision. */
  elsewhere(comments: ReviewComment[]): void {
    this.review = {
      ...this.review,
      revision: this.review.revision + 1,
      comments,
    };
  }
}

interface Fixtures {
  tasks: TaskDriver;
  daemon: FakeDaemon;
  drafts: Drafts;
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
  drafts: async ({}, use) => {
    await use(new Drafts());
  },
  daemon: async ({ coordinator, tasks, drafts }, use) => {
    const daemon = await FakeDaemon.enroll(coordinator, "dev-01");
    const stale = (revision: unknown) => {
      if (revision !== drafts.review.revision)
        throw new Refusal(-32009, "the drafts changed", drafts.review);
    };
    daemon
      .handle("repository/list", () => ({
        repositories: [{ id: "re-angelia", path: "/src/angelia", vcs: "jj" }],
      }))
      .handle("thread/read", (_params, { thread }) => ({
        id: thread,
        turns: [],
      }))
      .handle("workspace/diff", (params) => {
        const offset = (params.offset as number | undefined) ?? 0;
        const limit = (params.limit as number | undefined) ?? 100;
        const page = drafts.files.slice(offset, offset + limit);
        const next = offset + limit;
        return {
          task: params.task,
          base: BASE,
          tree: params.tree ?? TREE,
          files: drafts.files.length,
          added: drafts.files.reduce((sum, file) => sum + file.added, 0),
          removed: drafts.files.reduce((sum, file) => sum + file.removed, 0),
          changes: page,
          ...(next < drafts.files.length ? { next } : {}),
        };
      })
      .handle("review/read", (params) => {
        drafts.review = { ...drafts.review, task: params.task as string };
        return drafts.review;
      })
      .handle("review/save", (params) => {
        drafts.saves.push(params);
        stale(params.revision);
        drafts.review = {
          task: params.task as string,
          revision: drafts.review.revision + 1,
          comments: params.comments as ReviewComment[],
        };
        return drafts.review;
      })
      .handle("review/submit", (params) => {
        drafts.submits.push(params);
        stale(params.revision);
        drafts.review = {
          ...drafts.review,
          revision: drafts.review.revision + 1,
          comments: [],
        };
        return { turn: "tu-review", review: drafts.review };
      });
    await daemon.connect();
    await tasks.reachable(daemon.id);
    await use(daemon);
    daemon.close();
  },
});

/** Logs in and opens the review of a new task from the Review tab. */
async function openReview(
  page: Page,
  { tasks, daemon }: Pick<Fixtures, "tasks" | "daemon">,
): Promise<{ task: Task; review: Locator }> {
  const task = await tasks.create("re-angelia", "claude", daemon.id);
  await logIn(page);
  await page
    .getByRole("navigation", { name: "Sessions" })
    .locator(`a[href$="/tasks/${task.id}"]`)
    .click();
  await page
    .getByRole("navigation", { name: "Views" })
    .getByRole("link", { name: "Review" })
    .click();
  await expect(page).toHaveURL(new RegExp(`/tasks/${task.id}/review$`));
  const review = page.getByRole("region", { name: "Review" });
  await expect(review.getByText("2 files")).toBeVisible();
  return { task, review };
}

function file(review: Locator, path: string): Locator {
  return review.getByRole("region", { name: path, exact: true });
}

/** The gutter cell of an added line, by its number in the new file. */
function addedGutter(section: Locator, line: number): Locator {
  return section.locator("td.diff-gutter-insert", {
    hasText: new RegExp(`^${line}$`),
  });
}

test("a comment is kept as a draft on the daemon and the badges count it", async ({
  page,
  tasks,
  daemon,
  drafts,
}) => {
  const { task, review } = await openReview(page, { tasks, daemon });
  const merge = file(review, MERGE.path);
  const send = review.getByRole("button", { name: /^Send/ });
  await expect(send).toHaveText("Send 0");
  await expect(send).toBeDisabled();

  // A gutter click opens the form, and a click with Shift stretches it.
  await addedGutter(merge, 15).click();
  await addedGutter(merge, 17).click({ modifiers: ["Shift"] });
  const form = merge.getByRole("form", { name: "Comment" });
  await expect(form.getByLabel("From line")).toHaveValue("15");
  await expect(form.getByLabel("To line")).toHaveValue("17");
  await form
    .getByRole("textbox", { name: "Comment" })
    .fill("Callers expect a Map.");
  await form.getByRole("button", { name: "Keep draft" }).click();

  const comment = merge.getByRole("article", {
    name: "Comment on lines 15 to 17",
  });
  await expect(comment).toContainText("Callers expect a Map.");
  expect(drafts.saves).toEqual([
    {
      task: task.id,
      revision: 0,
      comments: [
        {
          path: MERGE.path,
          side: "new",
          start: 15,
          end: 17,
          text: "Callers expect a Map.",
        },
      ],
    },
  ]);
  await expect(send).toHaveText("Send 1");
  const tab = page
    .getByRole("navigation", { name: "Views" })
    .getByRole("link", { name: /^Review/ });
  await expect(tab).toContainText("1");
  await expect(
    review.getByRole("navigation", { name: "Changed files" }),
  ).toContainText("merge.ts1");

  // The draft lives on the daemon, so a reload shows it again.
  await page.reload();
  await expect(
    file(review, MERGE.path).getByRole("article", {
      name: "Comment on lines 15 to 17",
    }),
  ).toBeVisible();
  await expect(review.getByRole("button", { name: /^Send/ })).toHaveText(
    "Send 1",
  );
});

test("a removed line takes the old side, and an edit replaces its draft", async ({
  page,
  tasks,
  daemon,
  drafts,
}) => {
  drafts.elsewhere([
    {
      path: MERGE.path,
      side: "new",
      start: 15,
      end: 17,
      text: "Callers expect a Map.",
    },
  ]);
  const { review } = await openReview(page, { tasks, daemon });
  const merge = file(review, MERGE.path);
  const form = merge.getByRole("form", { name: "Comment" });
  const send = review.getByRole("button", { name: /^Send/ });
  await expect(send).toHaveText("Send 1");

  await merge.locator("td.diff-gutter-delete", { hasText: /^15$/ }).click();
  await expect(form.getByLabel("Side")).toHaveValue("old");
  await form.getByRole("textbox", { name: "Comment" }).fill("Why drop this?");
  await form.getByRole("button", { name: "Keep draft" }).click();
  await expect(
    merge.getByRole("article", { name: "Comment on removed line 15" }),
  ).toBeVisible();
  await merge
    .getByRole("article", { name: "Comment on lines 15 to 17" })
    .getByRole("button", { name: "Edit" })
    .click();
  await form.getByRole("textbox", { name: "Comment" }).fill("Return the Map.");
  await form.getByRole("button", { name: "Keep draft" }).click();
  await expect(
    merge.getByRole("article", { name: "Comment on lines 15 to 17" }),
  ).toContainText("Return the Map.");
  expect(drafts.review.comments.map((draft) => draft.text)).toEqual([
    "Return the Map.",
    "Why drop this?",
  ]);
  await expect(send).toHaveText("Send 2");
});

test("a stale save keeps the drafts another client saved", async ({
  page,
  tasks,
  daemon,
  drafts,
}) => {
  const { review } = await openReview(page, { tasks, daemon });
  const theirs: ReviewComment = {
    path: TASKS.path,
    side: "new",
    start: 1,
    end: 1,
    text: "Why twenty?",
  };
  drafts.elsewhere([theirs]);

  const merge = file(review, MERGE.path);
  await addedGutter(merge, 17).click();
  const form = merge.getByRole("form", { name: "Comment" });
  await form.getByRole("textbox", { name: "Comment" }).fill("Name the list.");
  await form.getByRole("button", { name: "Keep draft" }).click();

  await expect(
    file(review, TASKS.path).getByRole("article", {
      name: "Comment on line 1",
    }),
  ).toContainText("Why twenty?");
  await expect(
    merge.getByRole("article", { name: "Comment on line 17" }),
  ).toBeVisible();
  expect(drafts.saves.map((save) => save.revision)).toEqual([0, 1]);
  expect(drafts.review.comments.map((draft) => draft.text)).toEqual([
    "Why twenty?",
    "Name the list.",
  ]);
  await expect(review.getByRole("button", { name: /^Send/ })).toHaveText(
    "Send 2",
  );
});

test("sending the drafts starts a turn with the message and clears the badge", async ({
  page,
  tasks,
  daemon,
  drafts,
}) => {
  const { task, review } = await openReview(page, { tasks, daemon });
  const merge = file(review, MERGE.path);
  await addedGutter(merge, 15).click();
  const form = merge.getByRole("form", { name: "Comment" });
  await form.getByRole("textbox", { name: "Comment" }).fill("Keep the Map.");
  await form.getByRole("button", { name: "Keep draft" }).click();
  await expect(review.getByRole("button", { name: /^Send/ })).toHaveText(
    "Send 1",
  );

  await review.getByLabel("Message to the agent").fill("One more pass.");
  await review.getByRole("button", { name: /^Send/ }).click();
  await expect(review.getByRole("status")).toHaveText(
    "Sent 1 comment to the agent. Open the chat",
  );
  expect(drafts.submits).toEqual([
    {
      task: task.id,
      revision: 1,
      message: "One more pass.",
      agent: "claude",
    },
  ]);
  await expect(review.getByRole("button", { name: /^Send/ })).toHaveText(
    "Send 0",
  );
  await expect(review.getByLabel("Message to the agent")).toHaveValue("");
  await expect(
    page.getByRole("navigation", { name: "Views" }).getByRole("link", {
      name: "Review",
      exact: true,
    }),
  ).toBeVisible();
  await expect(review.getByRole("article")).toHaveCount(0);
});

test("files are marked viewed until their diff changes, and the view splits", async ({
  page,
  tasks,
  daemon,
  drafts,
}) => {
  const { review } = await openReview(page, { tasks, daemon });
  const files = review.getByRole("navigation", { name: "Changed files" });
  const merge = file(review, MERGE.path);
  const head = merge.getByRole("button", { name: new RegExp(MERGE.path) });
  await expect(head).toHaveAttribute("aria-expanded", "true");
  await expect(review.getByText("0 of 2 viewed")).toBeVisible();

  await files.getByLabel(`Viewed ${MERGE.path}`).check();
  await expect(head).toHaveAttribute("aria-expanded", "false");
  await expect(merge.locator(".file-diff")).toHaveCount(0);
  await expect(review.getByText("1 of 2 viewed")).toBeVisible();

  // The mark stays on this device across a reload.
  await page.reload();
  await expect(files.getByLabel(`Viewed ${MERGE.path}`)).toBeChecked();
  await expect(head).toHaveAttribute("aria-expanded", "false");

  // The keyboard moves between files and marks the current one.
  await head.focus();
  await page.keyboard.press("j");
  await expect(
    file(review, TASKS.path).getByRole("button", {
      name: new RegExp(TASKS.path),
    }),
  ).toBeFocused();
  await page.keyboard.press("v");
  await expect(files.getByLabel(`Viewed ${TASKS.path}`)).toBeChecked();
  await page.keyboard.press("v");
  await expect(files.getByLabel(`Viewed ${TASKS.path}`)).not.toBeChecked();
  await page.keyboard.press("c");
  await expect(
    file(review, TASKS.path).getByRole("form", { name: "Comment" }),
  ).toBeVisible();
  await page.keyboard.press("Escape");

  // A new diff of the file lapses its mark.
  drafts.files = [
    { ...MERGE, diff: `${MERGE.diff}+      seen.add(task.id);\n`, added: 3 },
    TASKS,
  ];
  await review.getByRole("button", { name: "Reload" }).click();
  await expect(files.getByLabel(`Viewed ${MERGE.path}`)).not.toBeChecked();
  await expect(review.getByText("0 of 2 viewed")).toBeVisible();
  await expect(head).toHaveAttribute("aria-expanded", "true");

  // Split draws the old and new sides apart, and the choice is kept.
  await expect(merge.locator("table.diff-unified")).toHaveCount(1);
  await review.getByRole("button", { name: "Split" }).click();
  await expect(merge.locator("table.diff-split")).toHaveCount(1);
  await page.reload();
  await expect(merge.locator("table.diff-split")).toHaveCount(1);
  await expect(review.getByRole("button", { name: "Split" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  await review.getByRole("button", { name: "Unified" }).click();
  await expect(merge.locator("table.diff-unified")).toHaveCount(1);
});

test("a file mounts its diff near the viewport, and a large one stays folded", async ({
  page,
  tasks,
  daemon,
  drafts,
}) => {
  const body = Array.from({ length: 60 }, (_, at) => `+line ${at + 1}`);
  const many = Array.from({ length: 40 }, (_, at): WorkspaceFileChange => ({
    path: `src/file-${String(at).padStart(2, "0")}.txt`,
    change: "add",
    diff: `@@ -0,0 +1,60 @@\n${body.join("\n")}\n`,
    added: 60,
    removed: 0,
  }));
  const large: WorkspaceFileChange = {
    path: "src/zz-large.txt",
    change: "add",
    diff: `@@ -0,0 +1,2000 @@\n${Array.from({ length: 2000 }, (_, at) => `+row ${at}`).join("\n")}\n`,
    added: 2000,
    removed: 0,
  };
  drafts.files = [...many, large];

  const task = await tasks.create("re-angelia", "claude", daemon.id);
  await logIn(page);
  await page.goto(`/tasks/${task.id}/review`);
  const review = page.getByRole("region", { name: "Review" });
  await expect(review.getByText("41 files")).toBeVisible();

  await expect(file(review, many[0].path).locator(".file-diff")).toHaveCount(1);
  const last = file(review, many[39].path);
  await expect(last.locator(".file-diff")).toHaveCount(0);
  await expect(last.locator(".review-placeholder")).toHaveCount(1);
  await last.scrollIntoViewIfNeeded();
  await expect(last.locator(".file-diff")).toHaveCount(1);

  const folded = file(review, large.path);
  await expect(folded).toContainText("2,002 diff lines, folded until opened.");
  await folded.getByRole("button", { name: new RegExp(large.path) }).click();
  await expect(folded.locator(".file-diff")).toHaveCount(1);
});

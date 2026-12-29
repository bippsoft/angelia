// The signing screen of ADR 0079 against a real coordinator and the fake
// daemon, which serves the diff. The coordinator relays `signing/request`
// to native clients alone under ADR 0072, so the desktop tests run the page
// under the IPC stand-in of `desktop.ts` and hand it the request as the
// app's socket would. The web test sends the request from the daemon and
// checks that the browser shows no signing screen and no signing action.
import type { Page } from "@playwright/test";

import { FakeDaemon, type Received } from "./daemon.ts";
import {
  deliver,
  installDesktop,
  type SignerStandIn,
  sent,
  signs,
} from "./desktop.ts";
import { expect, logIn, test as base } from "./fixtures.ts";
import { TaskDriver } from "./tasks.ts";

const NONCE = "0123456789abcdef0123456789abcdef";
const TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const PARENT = "a".repeat(40);
const ADA = "Ada Lovelace <ada@example.org> 1767000000 +0100";
const MESSAGE = "Add search.\n\nKeep the higher revision.\n";

function payload(parent = PARENT): string {
  return `tree ${TREE}\nparent ${parent}\nauthor ${ADA}\ncommitter ${ADA}\n\n${MESSAGE}`;
}

function params(daemon: FakeDaemon, parent = PARENT) {
  return {
    binding: {
      nonce: NONCE,
      tenant: daemon.tenant,
      repository: "re-angelia",
      task: "ta-1",
      target: "refs/heads/main",
      parent: PARENT,
    },
    header: "gpgsig",
    payload: payload(parent),
    committer: {
      name: "Ada Lovelace",
      email: "ada@example.org",
      seconds: 1767000000,
      offset: 3600,
    },
  };
}

const test = base.extend<{ daemon: FakeDaemon; diffs: Received[] }>({
  // Playwright reads the fixtures a fixture needs from its first parameter,
  // so this one, which needs none, keeps the empty pattern.
  // eslint-disable-next-line no-empty-pattern
  diffs: async ({}, use) => {
    await use([]);
  },
  daemon: async ({ coordinator, diffs }, use) => {
    await coordinator.bootstrapOwner();
    const tasks = await TaskDriver.connect(coordinator);
    const daemon = await FakeDaemon.enroll(coordinator, "dev-01");
    daemon.handle("repository/list", () => ({
      repositories: [{ id: "re-angelia", path: "/src/angelia", vcs: "git" }],
    }));
    daemon.handle("workspace/diff", (diffParams, received) => {
      diffs.push(received);
      return {
        task: diffParams.task,
        base: PARENT,
        tree: diffParams.tree,
        files: 1,
        added: 1,
        removed: 1,
        changes: [
          {
            path: "packages/client/src/merge.ts",
            change: "update",
            diff: "@@ -15 +15 @@\n-  if (!current) {\n+  if (!current || task.revision > current.revision) {\n",
            added: 1,
            removed: 1,
          },
        ],
      };
    });
    await daemon.connect();
    await tasks.reachable(daemon.id);
    await use(daemon);
    daemon.close();
    tasks.close();
  },
});

async function request(page: Page, daemon: FakeDaemon, parent = PARENT) {
  await deliver(page, {
    version: 1,
    routing: {
      tenant: daemon.tenant,
      daemon: daemon.id,
      kind: "signing/request",
      request: NONCE,
    },
    payload: {
      jsonrpc: "2.0",
      id: NONCE,
      method: "signing/request",
      params: params(daemon, parent),
    },
  });
  const banner = page.getByRole("list", { name: "Signing requests" });
  await expect(banner).toContainText("refs/heads/main");
  await banner.getByRole("link", { name: "Review it" }).click();
  await expect(page).toHaveURL(new RegExp(`/signing/${NONCE}$`));
  return page.getByRole("region", { name: /^Sign and land on main/ });
}

/** The page's answer to the request, once it sent one. */
async function answer(page: Page) {
  const frame = async () =>
    (await sent(page))
      .map(({ payload: frame }) => frame)
      .find((frame) => frame.id === NONCE);
  await expect.poll(frame).toBeDefined();
  return frame();
}

function fact(screen: ReturnType<Page["getByRole"]>, label: string) {
  return screen.locator(".fact").filter({ hasText: new RegExp(`^${label}`) });
}

test.describe("desktop", () => {
  test.beforeEach(async ({ page }) => installDesktop(page));

  test("the screen shows every commit field parsed from the payload", async ({
    page,
    daemon,
    diffs,
  }) => {
    await logIn(page);
    const screen = await request(page, daemon);

    await expect(screen.getByRole("status")).toHaveText("Ready to sign");
    await expect(fact(screen, "Repository")).toContainText("re-angelia");
    await expect(fact(screen, "Target")).toContainText("refs/heads/main");
    await expect(fact(screen, "Parent")).toContainText(PARENT);
    await expect(fact(screen, "Tree")).toContainText(TREE);
    await expect(fact(screen, "Author")).toContainText(
      "Ada Lovelace <ada@example.org> · 2025-12-29 10:20:00 +0100",
    );
    await expect(fact(screen, "Committer")).toContainText("Ada Lovelace");
    await expect(screen.getByLabel("Message")).toHaveText(MESSAGE);
    await expect(
      screen.getByLabel("packages/client/src/merge.ts"),
    ).toContainText("task.revision > current.revision");
    await expect(screen.getByLabel("Raw payload")).toHaveText(payload());

    // The diff is read against the tree the payload names.
    expect(diffs.map(({ params: diff }) => [diff.task, diff.tree])).toEqual([
      ["ta-1", TREE],
    ]);
    await expect(screen.getByRole("alert")).toHaveCount(0);
    await expect(
      screen.getByRole("region", { name: "Signing key" }),
    ).toContainText("GnuPG's default key signs");

    // The signer gets the payload the screen parsed, and the answer carries
    // the binding unchanged with the signature.
    await screen.getByRole("button", { name: "Sign" }).click();
    await expect(
      page.getByRole("region", { name: "Signing", exact: true }),
    ).toContainText("Signed.");
    expect(await signs(page)).toEqual([{ nonce: NONCE, payload: payload() }]);
    expect(await answer(page)).toEqual({
      jsonrpc: "2.0",
      id: NONCE,
      result: {
        binding: params(daemon).binding,
        signature: expect.stringContaining("BEGIN PGP SIGNATURE"),
      },
    });
  });

  test("a payload whose parent differs from the binding blocks signing", async ({
    page,
    daemon,
  }) => {
    await logIn(page);
    const other = "b".repeat(40);
    const screen = await request(page, daemon, other);

    await expect(screen.getByRole("status")).toHaveText("Signing blocked");
    await expect(screen.getByRole("alert")).toContainText(
      `The payload's parent ${other} differs from the binding's parent ${PARENT}.`,
    );
    // The screen shows the parent the payload carries, not the binding's.
    await expect(fact(screen, "Parent")).toContainText(other);
    await expect(screen.getByRole("button", { name: "Sign" })).toBeDisabled();

    await screen.getByRole("button", { name: "Decline" }).click();
    await expect(
      page.getByRole("list", { name: "Signing requests" }),
    ).toHaveCount(0);
    await expect
      .poll(async () =>
        (await sent(page))
          .map(({ payload: frame }) => frame)
          .find((frame) => frame.id === NONCE),
      )
      .toMatchObject({
        jsonrpc: "2.0",
        id: NONCE,
        error: {
          code: -32602,
          message: expect.stringMatching(/differs from the binding/),
        },
      });
  });
});

test.describe("desktop signer", () => {
  const signer = (sign?: SignerStandIn["sign"]): SignerStandIn => ({
    key: {
      fingerprint: "1897ED065EA6A0F5846DC5A5A6983054003A60D8",
      userIds: ["Ada Lovelace <ada@example.org>"],
    },
    sign,
  });

  test("a refusal by gpg ends the request with the signer's error", async ({
    page,
    daemon,
  }) => {
    const message =
      "gpg did not sign, since the PIN entry was cancelled (gpg: signing failed: Operation cancelled)";
    await installDesktop(
      page,
      signer({ failure: { kind: "refused", message } }),
    );
    await logIn(page);
    const screen = await request(page, daemon);
    await expect(
      screen.getByRole("region", { name: "Signing key" }),
    ).toContainText("1897ED065EA6A0F5846DC5A5A6983054003A60D8");

    await screen.getByRole("button", { name: "Sign" }).click();
    expect(await answer(page)).toEqual({
      jsonrpc: "2.0",
      id: NONCE,
      error: { code: -32013, message },
    });
    await expect(
      page.getByRole("region", { name: "Signing", exact: true }),
    ).toContainText(`ended without a signature. ${message}.`);
    await expect(
      page.getByRole("list", { name: "Signing requests" }),
    ).toHaveCount(0);
  });

  test("the wait for gpg asks for the touch and a cancel keeps the request", async ({
    page,
    daemon,
  }) => {
    await installDesktop(page, signer());
    await logIn(page);
    const screen = await request(page, daemon);

    await screen.getByRole("button", { name: "Sign" }).click();
    await expect(screen.getByRole("status")).toHaveText("Waiting for gpg");
    const wait = screen.getByRole("region", { name: "Waiting for gpg" });
    await expect(wait).toContainText("touch the YubiKey when it blinks");
    await expect(wait).toContainText("The request expires at");
    await expect(screen.getByRole("button", { name: "Decline" })).toHaveCount(
      0,
    );

    await screen.getByRole("button", { name: "Cancel" }).click();
    await expect(screen.getByRole("status")).toHaveText("Ready to sign");
    await expect(screen).toContainText(
      "No signature was made, since the signature was stopped in the app.",
    );
    await expect(screen.getByRole("button", { name: "Sign" })).toBeEnabled();
    // The request stays open, so the page has not answered it.
    expect(
      (await sent(page)).some(({ payload: frame }) => frame.id === NONCE),
    ).toBe(false);
  });

  test("a key without the committer email warns before signing", async ({
    page,
    daemon,
  }) => {
    await installDesktop(page, {
      key: {
        fingerprint: "1897ED065EA6A0F5846DC5A5A6983054003A60D8",
        userIds: ["Ada <ada@work.example>"],
      },
    });
    await logIn(page);
    const screen = await request(page, daemon);
    await expect(
      screen.getByRole("region", { name: "Signing key" }),
    ).toContainText(
      "This key has no user ID with the committer email ada@example.org",
    );
  });
});

test("the web client has no signing screen and no signing action", async ({
  page,
  daemon,
}) => {
  await logIn(page);
  daemon.request("signing/request", params(daemon), NONCE);
  // The coordinator relays the request to no browser, and the page would
  // not show it if it did.
  await page.waitForTimeout(1000);
  await expect(
    page.getByRole("list", { name: "Signing requests" }),
  ).toHaveCount(0);

  await page.goto(`/signing/${NONCE}`);
  await expect(page.getByRole("region", { name: "Signing" })).toContainText(
    "Signing happens in the desktop app",
  );
  await expect(page.getByRole("button", { name: "Sign" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Decline" })).toHaveCount(0);
});

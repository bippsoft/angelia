// Settings, Daemons of ADR 0093, against a real coordinator and the real
// `angelia-daemon`. The test mints a join token in the page, runs the command
// the page shows on a scratch host directory, and revokes the daemon that
// enrolls. A second test refuses the listing as the coordinator refuses a
// user without the owner's permission, and the section stays out of sight.
import { type ChildProcess, spawn } from "node:child_process";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

import type { Page } from "@playwright/test";

import { expect, logIn, test } from "./fixtures.ts";
import { daemonBinary } from "./host.ts";

function settingsNav(page: Page) {
  return page.getByRole("navigation", { name: "Settings" });
}

/** Runs `command` with `sh` in `dir`, with `angelia-daemon` on `PATH`. */
function runShown(command: string, dir: string) {
  let log = "";
  const child: ChildProcess = spawn("sh", ["-c", command], {
    cwd: dir,
    env: {
      PATH: `${dirname(daemonBinary)}:${process.env.PATH ?? ""}`,
      HOME: dir,
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  child.stdout?.on("data", (chunk: Buffer) => (log += chunk.toString()));
  child.stderr?.on("data", (chunk: Buffer) => (log += chunk.toString()));
  const exited = new Promise<number | null>((done) =>
    child.once("exit", (code) => done(code)),
  );
  return { child, exited, log: () => log };
}

test("the owner mints a join token, enrolls a host with the shown command and revokes it after confirming", async ({
  page,
  coordinator,
}, testInfo) => {
  await coordinator.bootstrapOwner();
  await logIn(page);
  await page.getByRole("link", { name: "Settings" }).click();
  await settingsNav(page)
    .getByRole("link", { name: "Daemons", exact: true })
    .click();
  await expect(page).toHaveURL(/\/settings\/daemons$/);
  const section = page.getByRole("region", { name: "Daemons", exact: true });
  await expect(section.getByText("No daemon has enrolled yet.")).toBeVisible();

  // The token shows once, with its expiry and the command that uses it.
  await section.getByRole("button", { name: "Mint a join token" }).click();
  const minted = section.getByRole("region", { name: "Join token" });
  const token =
    (await minted.getByLabel("Token", { exact: true }).textContent()) ?? "";
  expect(token).toMatch(/^agj_[A-Za-z0-9_-]{43}$/);
  await expect(minted.getByText(/expires at/)).toBeVisible();
  const expiry = await minted.locator("time").getAttribute("datetime");
  const left = Date.parse(expiry ?? "") - Date.now();
  expect(left).toBeGreaterThan(55 * 60_000);
  expect(left).toBeLessThanOrEqual(60 * 60_000);

  await minted.getByLabel("Name of the host").fill("dev-01");
  const command =
    (await minted.getByLabel("Command", { exact: true }).textContent()) ?? "";
  expect(command).toContain(`printf '%s\\n' ${token} > join-token`);
  expect(command).toContain(
    `angelia-daemon run --coordinator=${coordinator.url} --join-token-file="$PWD/join-token" --state-dir="$PWD/angelia-daemon" --name=dev-01`,
  );

  const stateRoot = process.env.ANGELIA_E2E_STATE_ROOT ?? tmpdir();
  const dir = await mkdtemp(join(stateRoot, "angelia-shown-"));
  const daemon = runShown(command, dir);
  try {
    const listed = section.getByRole("list", { name: "Enrolled daemons" });
    const row = listed.getByRole("listitem", { name: "dev-01" });
    await expect(row.getByText("Connected", { exact: true })).toBeVisible({
      timeout: 30_000,
    });

    // Done drops the token, and nothing in the page shows it again.
    await minted.getByRole("button", { name: "Done" }).click();
    await expect(page.getByText(token)).toHaveCount(0);

    // A revoke asks first, and Cancel sends nothing.
    const revokes: string[] = [];
    page.on("request", (request) => {
      if (request.method() === "POST" && request.url().endsWith("/revoke"))
        revokes.push(request.url());
    });
    await row.getByRole("button", { name: "Revoke dev-01" }).click();
    const confirm = row.getByRole("group", { name: "Revoke dev-01" });
    await expect(confirm).toContainText("needs a new join token");
    await confirm.getByRole("button", { name: "Cancel" }).click();
    await expect(confirm).toHaveCount(0);
    expect(revokes).toEqual([]);

    await row.getByRole("button", { name: "Revoke dev-01" }).click();
    await confirm.getByRole("button", { name: "Revoke daemon" }).click();
    await expect(row.getByText(/^Revoked /)).toBeVisible();
    await expect(
      row.getByRole("button", { name: "Revoke dev-01" }),
    ).toHaveCount(0);
    expect(revokes).toHaveLength(1);

    // The daemon stops on close code 4003 as a refusal, with status 2.
    const code = await Promise.race([
      daemon.exited,
      new Promise<string>((done) => setTimeout(() => done("running"), 20_000)),
    ]);
    expect(code, daemon.log()).toBe(2);
  } finally {
    daemon.child.kill("SIGTERM");
    await rm(dir, { recursive: true, force: true });
    if (testInfo.status !== testInfo.expectedStatus)
      console.error(`daemon log of "${testInfo.title}":\n${daemon.log()}`);
  }
});

test("a user without the owner's permission does not see the Daemons section", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  // Every session holds the owner's permission until M2 under ADR 0011, so
  // the refusal the coordinator gives any other user comes from the test.
  let refused = 0;
  await page.route("**/api/v1/daemons", (route) => {
    refused += 1;
    return route.fulfill({
      status: 403,
      contentType: "application/json",
      body: JSON.stringify({
        error: "forbidden",
        message: "managing daemons needs the owner's permission",
      }),
    });
  });
  await logIn(page);
  await page.getByRole("link", { name: "Settings" }).click();
  const nav = settingsNav(page);
  await expect.poll(() => refused).toBeGreaterThan(0);
  await expect(
    nav.getByRole("link", { name: "Models and agents" }),
  ).toBeVisible();
  await expect(
    nav.getByRole("link", { name: "Daemons", exact: true }),
  ).toHaveCount(0);

  await page.goto("/settings/daemons");
  await expect.poll(() => refused).toBeGreaterThan(1);
  await expect(page).toHaveURL(/\/settings$/);
  await expect(page.getByRole("region", { name: "Appearance" })).toBeVisible();
  await expect(
    page.getByRole("region", { name: "Daemons", exact: true }),
  ).toHaveCount(0);
});

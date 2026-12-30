// The repository registration form of ADR 0094, against a real coordinator
// and the real daemon of `host.ts`, whose agents are the fake agent. The
// daemon detects each repository itself under ADR 0055, so its refusals are
// the ones a user meets. A second daemon enrolls and never connects, so the
// form must not offer it.
import { resolve } from "node:path";

import { FakeDaemon } from "./daemon.ts";
import { expect, logIn, test as base } from "./fixtures.ts";
import { Host } from "./host.ts";

// No agent starts here, so any transcript serves.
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
      await FakeDaemon.enroll(coordinator, "offline");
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

test.setTimeout(120_000);

test("registers a repository on a connected daemon and offers it at once", async ({
  page,
  host,
}) => {
  const lib = await host.gitRepository("lib");
  const jjOnly = await host.jjRepository("jj-only");

  await logIn(page);
  await page.goto("/new");
  const newTask = page.getByRole("region", { name: "New task" });
  const choice = newTask.getByLabel("Repository", { exact: true });
  const form = page.getByRole("group", { name: "Register a repository" });
  const path = form.getByLabel("Path");
  const shell = form.getByLabel("devShell");
  const packages = form.getByLabel("Fallback packages");
  const register = form.getByRole("button", { name: "Register" });

  // Only the daemon that answered the listing is offered.
  await expect(form.getByLabel("Daemon").locator("option")).toHaveText([
    "dev-01",
  ]);
  await expect(choice.locator("option")).toHaveCount(1);

  // A jj repository without colocation is refused beside the path, with the
  // command that fixes it.
  await path.fill(jjOnly);
  await register.click();
  await expect(path).toHaveAttribute("aria-invalid", "true");
  await expect(path).toHaveAccessibleDescription(/is not colocated with git/);
  await expect(form.locator(".register-command")).toContainText(
    "git colocation enable",
  );
  await expect(form.locator(".register-command")).toContainText(jjOnly);

  await path.fill("repos/lib");
  await register.click();
  await expect(path).toHaveAccessibleDescription(
    "the path `repos/lib` is not absolute",
  );

  // Invalid params land beside the field whose value the daemon quotes.
  await path.fill(lib);
  await shell.fill("1ci");
  await register.click();
  await expect(shell).toHaveAccessibleDescription(/`1ci` is not a devShell/);
  await expect(path).not.toHaveAttribute("aria-invalid");

  await shell.fill("ci");
  await packages.fill("hello a..b");
  await register.click();
  await expect(packages).toHaveAccessibleDescription(
    /`a\.\.b` is not a nixpkgs attribute path/,
  );
  await expect(shell).not.toHaveAttribute("aria-invalid");

  // The registered repository is offered and chosen without a reload.
  await packages.fill("python3, hello");
  await register.click();
  await expect(form.getByRole("status")).toHaveText(
    `Registered the git repository ${lib} on dev-01.`,
  );
  await expect(choice.locator("option")).toHaveCount(2);
  await expect(choice.locator("option:checked")).toHaveText(lib);
  await expect(choice).toHaveAccessibleDescription(
    "git, devShell ci, fallback packages python3 hello",
  );
  const [first] = (await host.registry()).filter((known) => known.path === lib);
  expect(first).toMatchObject({ shell: "ci", packages: ["python3", "hello"] });

  // Registering again updates the shell and the packages in place.
  await shell.fill("");
  await packages.fill("jq");
  await register.click();
  await expect(choice).toHaveAccessibleDescription(
    "git, devShell default, fallback packages jq",
  );
  await expect(choice.locator("option")).toHaveCount(2);
  const again = (await host.registry()).filter((known) => known.path === lib);
  expect(again).toEqual([
    { id: first?.id, path: lib, vcs: "git", packages: ["jq"] },
  ]);
});

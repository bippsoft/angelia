// Passkeys under ADR 0050, against a virtual authenticator that Chromium
// provides through the DevTools protocol. The authenticator verifies the
// user and holds discoverable credentials, as a platform passkey does.
import { generateKeyPairSync, randomBytes } from "node:crypto";

import type { CDPSession, Page } from "@playwright/test";

import { PASSWORD } from "./coordinator.ts";
import { connection, expect, logIn, test } from "./fixtures.ts";

test.use({ passkeys: true });

async function virtualAuthenticator(
  page: Page,
): Promise<{ cdp: CDPSession; authenticatorId: string }> {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  const { authenticatorId } = await cdp.send(
    "WebAuthn.addVirtualAuthenticator",
    {
      options: {
        protocol: "ctap2",
        transport: "internal",
        hasResidentKey: true,
        hasUserVerification: true,
        isUserVerified: true,
        automaticPresenceSimulation: true,
      },
    },
  );
  return { cdp, authenticatorId };
}

test("a passkey added in the shell logs in without the password", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  const { cdp, authenticatorId } = await virtualAuthenticator(page);
  await logIn(page);

  const section = page.getByRole("region", { name: "Passkeys" });
  await expect(section.getByText("No passkey is registered")).toBeVisible();

  // Adding a passkey asks for the password again.
  await section.getByLabel("Current password").fill("not the password at all");
  await section.getByRole("button", { name: "Add a passkey" }).click();
  await expect(section.getByRole("alert")).toHaveText("The password is wrong.");

  await section.getByLabel("Current password").fill(PASSWORD);
  await section.getByRole("button", { name: "Add a passkey" }).click();
  await expect(section.getByRole("status")).toHaveText(
    "The passkey was added.",
  );
  const listed = section
    .getByRole("list", { name: "Registered passkeys" })
    .getByRole("listitem");
  await expect(listed).toHaveCount(1);
  await expect(listed).toContainText("not used yet");

  const { credentials } = await cdp.send("WebAuthn.getCredentials", {
    authenticatorId,
  });
  expect(credentials).toHaveLength(1);
  expect(credentials[0]?.rpId).toBe("localhost");
  expect(credentials[0]?.isResidentCredential).toBe(true);

  // A second registration on the same authenticator is excluded.
  await section.getByLabel("Current password").fill(PASSWORD);
  await section.getByRole("button", { name: "Add a passkey" }).click();
  await expect(section.getByRole("alert")).toBeVisible();
  await expect(listed).toHaveCount(1);

  await page.getByRole("button", { name: "Log out" }).click();
  await expect(page).toHaveURL(/\/login$/);
  await page.getByRole("button", { name: "Log in with a passkey" }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(connection(page)).toHaveText("Connected");
  await expect(listed).toContainText("last used");
});

test("a removed passkey no longer logs in", async ({ page, coordinator }) => {
  await coordinator.bootstrapOwner();
  const { cdp, authenticatorId } = await virtualAuthenticator(page);
  await logIn(page);

  const section = page.getByRole("region", { name: "Passkeys" });
  await section.getByLabel("Current password").fill(PASSWORD);
  await section.getByRole("button", { name: "Add a passkey" }).click();
  const listed = section
    .getByRole("list", { name: "Registered passkeys" })
    .getByRole("listitem");
  await expect(listed).toHaveCount(1);

  // Removing asks for the password again.
  await listed.getByRole("button", { name: /^Remove the passkey/ }).click();
  const confirm = listed.getByRole("form", { name: "Remove passkey" });
  await confirm
    .getByLabel("Password to remove this passkey")
    .fill("not the password at all");
  await confirm.getByRole("button", { name: "Remove passkey" }).click();
  await expect(confirm.getByRole("alert")).toHaveText("The password is wrong.");
  await expect(listed).toHaveCount(1);

  await confirm.getByLabel("Password to remove this passkey").fill(PASSWORD);
  await confirm.getByRole("button", { name: "Remove passkey" }).click();
  await expect(section.getByText("No passkey is registered")).toBeVisible();

  // The authenticator still holds the credential, and the coordinator
  // refuses it.
  const { credentials } = await cdp.send("WebAuthn.getCredentials", {
    authenticatorId,
  });
  expect(credentials).toHaveLength(1);
  await page.getByRole("button", { name: "Log out" }).click();
  await expect(page).toHaveURL(/\/login$/);
  await page.getByRole("button", { name: "Log in with a passkey" }).click();
  await expect(page.getByRole("alert")).toHaveText(
    "The passkey was not accepted.",
  );
  await expect(page).toHaveURL(/\/login$/);
});

test("a passkey the coordinator never registered is refused", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  const { cdp, authenticatorId } = await virtualAuthenticator(page);
  const { privateKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
  await cdp.send("WebAuthn.addCredential", {
    authenticatorId,
    credential: {
      credentialId: randomBytes(16).toString("base64"),
      isResidentCredential: true,
      rpId: "localhost",
      privateKey: privateKey
        .export({ format: "der", type: "pkcs8" })
        .toString("base64"),
      userHandle: randomBytes(16).toString("base64"),
      signCount: 0,
    },
  });

  await page.goto("/login");
  await page.getByRole("button", { name: "Log in with a passkey" }).click();
  await expect(page.getByRole("alert")).toHaveText(
    "The passkey was not accepted.",
  );
  await expect(page).toHaveURL(/\/login$/);

  // The password still works.
  await page.getByLabel("Password").fill(PASSWORD);
  await page.getByRole("button", { name: "Log in", exact: true }).click();
  await expect(connection(page)).toHaveText("Connected");
});

// The web shell against a real coordinator: setup, login, logout, the end
// of a session, reconnecting across a restart, and protocol errors.
import type { WebSocket, WebSocketRoute } from "@playwright/test";

import { BOOTSTRAP_TOKEN, PASSWORD } from "./coordinator.ts";
import { connection, expect, logIn, test } from "./fixtures.ts";

test("setup creates the owner and opens the shell", async ({ page }) => {
  await page.goto("/");
  await expect(page).toHaveURL(/\/setup$/);

  await page
    .getByLabel("Bootstrap token")
    .fill("agb_not_the_token_0123456789abcdef");
  await page.getByLabel("Password", { exact: true }).fill(PASSWORD);
  await page.getByLabel("Confirm password").fill(PASSWORD);
  await page
    .getByRole("button", { name: "Create the owner and log in" })
    .click();
  await expect(page.getByRole("alert")).toHaveText(
    /The bootstrap token is wrong/,
  );

  await page.getByLabel("Bootstrap token").fill(BOOTSTRAP_TOKEN);
  await page.getByLabel("Display name").fill("The Owner");
  await page
    .getByRole("button", { name: "Create the owner and log in" })
    .click();
  await expect(page).toHaveURL(/\/$/);
  await expect(connection(page)).toHaveText("Connected");
  await expect(
    page.getByRole("heading", { name: "No sessions yet" }),
  ).toBeVisible();
  await expect(page.getByText("The Owner")).toBeVisible();

  // Setup is offered only while no owner exists.
  await page.goto("/setup");
  await expect(page).toHaveURL(/\/login$/);
});

test("login refuses a wrong password, then keeps the session across a reload", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await page.goto("/");
  await expect(page).toHaveURL(/\/login/);
  await page.getByLabel("Password").fill("not the password at all");
  await page.getByRole("button", { name: "Log in" }).click();
  await expect(page.getByRole("alert")).toHaveText(
    "The username or password is wrong.",
  );

  await page.getByLabel("Password").fill(PASSWORD);
  await page.getByRole("button", { name: "Log in" }).click();
  await expect(page).toHaveURL(/\/$/);
  await expect(connection(page)).toHaveText("Connected");

  await page.reload();
  await expect(connection(page)).toHaveText("Connected");
  await expect(
    page.getByRole("heading", { name: "No sessions yet" }),
  ).toBeVisible();
});

test("logout ends the session", async ({ page, coordinator }) => {
  await coordinator.bootstrapOwner();
  await logIn(page);
  await page.getByRole("button", { name: "Log out" }).click();
  await expect(page).toHaveURL(/\/login$/);
  await expect(page.getByRole("button", { name: "Log in" })).toBeVisible();

  await page.goto("/");
  await expect(page).toHaveURL(/\/login/);
  const probe = await page.request.get("/api/v1/ws");
  expect(probe.status()).toBe(401);
});

test("a logout elsewhere closes the connection with 4002", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await logIn(page);
  // The page's request context shares its cookies, as another tab would.
  const answer = await page.request.post("/api/v1/logout");
  expect(answer.status()).toBe(204);
  await expect(page).toHaveURL(/\/login\?/);
  await expect(page.getByRole("status")).toHaveText(
    "This session was logged out. Log in again.",
  );
});

test("close code 4001 sends the user to log in again", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  let route: WebSocketRoute | undefined;
  await page.routeWebSocket("**/api/v1/ws", (ws) => {
    ws.connectToServer();
    route = ws;
  });
  await logIn(page);
  expect(route).toBeDefined();
  // An expired session takes the device's prompt history with it.
  await page.evaluate(() =>
    localStorage.setItem("angelia.prompt_history.us-1", '["Fix the build."]'),
  );
  await route?.close({ code: 4001, reason: "session expired" });
  await expect(page).toHaveURL(/\/login\?/);
  await expect(page.getByRole("status")).toHaveText(
    "Your session expired. Log in again.",
  );
  expect(
    await page.evaluate(() =>
      localStorage.getItem("angelia.prompt_history.us-1"),
    ),
  ).toBeNull();

  await page.getByLabel("Password").fill(PASSWORD);
  await page.getByRole("button", { name: "Log in" }).click();
  await expect(connection(page)).toHaveText("Connected");
});

test("the client reconnects after the coordinator restarts and replays its subscriptions", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  const sockets: { socket: WebSocket; kinds: string[] }[] = [];
  page.on("websocket", (socket) => {
    const entry = { socket, kinds: [] as string[] };
    sockets.push(entry);
    socket.on("framesent", (frame) => {
      const envelope = JSON.parse(frame.payload.toString()) as {
        routing: { kind: string };
      };
      entry.kinds.push(envelope.routing.kind);
    });
  });
  await logIn(page);
  const before = sockets.length;

  await coordinator.stop();
  await expect(connection(page)).toHaveText(/^Reconnecting/);
  await expect(page.getByRole("button", { name: "Retry now" })).toBeVisible();

  await coordinator.start();
  await expect(connection(page)).toHaveText("Connected", { timeout: 30_000 });
  await expect(
    page.getByRole("heading", { name: "No sessions yet" }),
  ).toBeVisible();

  // The socket that reconnected sent the session subscription again.
  const reconnected = sockets
    .slice(before)
    .find((entry) => entry.kinds.length > 0);
  expect(reconnected?.kinds).toContain("account/session");
});

test("a refused upgrade after a restart sends the user to log in", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  await logIn(page);
  await page.context().clearCookies();
  await coordinator.restart();
  await expect(page).toHaveURL(/\/login\?/, { timeout: 30_000 });
  await expect(page.getByRole("status")).toHaveText(
    "The coordinator no longer accepts this session. Log in again.",
  );
});

test("an unsupported protocol version is shown with the versions the coordinator speaks", async ({
  page,
  coordinator,
}) => {
  await coordinator.bootstrapOwner();
  // Rewrites every envelope the page sends to a version the coordinator does not speak.
  await page.routeWebSocket("**/api/v1/ws", (ws) => {
    const server = ws.connectToServer();
    ws.onMessage((message) => {
      const envelope = JSON.parse(message.toString()) as { version: number };
      server.send(JSON.stringify({ ...envelope, version: 2 }));
    });
  });
  await page.goto("/");
  await page.getByLabel("Password").fill(PASSWORD);
  await page.getByRole("button", { name: "Log in" }).click();
  await expect(page.getByRole("alert")).toHaveText(
    "The coordinator refused protocol version 2 and speaks version 1. Load a web client that matches this coordinator.",
  );
});

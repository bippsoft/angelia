import { defineConfig, devices } from "@playwright/test";

// Each test starts its own `angelia-coordinator` serving the built web app,
// from the fixture in `e2e/coordinator.ts`, so the config names no web server.
export default defineConfig({
  testDir: "e2e",
  fullyParallel: true,
  forbidOnly: process.env.CI !== undefined,
  reporter: "list",
  timeout: 60_000,
  use: {
    trace: "retain-on-failure",
  },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
});

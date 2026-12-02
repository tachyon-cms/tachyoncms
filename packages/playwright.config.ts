import { defineConfig, devices } from "@playwright/test";
import { ADMIN } from "./e2e/origins.ts";

export default defineConfig({
  testDir: "e2e",
  // One stub server holds the request log, so the tests take turns.
  workers: 1,
  forbidOnly: !!process.env.CI,
  reporter: process.env.CI ? "github" : "list",
  // A trace of each failure lands in test-results/, which CI keeps.
  use: { trace: "retain-on-failure" },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
  webServer: {
    command: "node e2e/server.ts",
    url: `${ADMIN}/requests`,
    reuseExistingServer: !process.env.CI,
  },
});

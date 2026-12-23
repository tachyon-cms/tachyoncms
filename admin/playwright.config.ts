import { defineConfig, devices } from "@playwright/test";
import { BASE } from "./e2e/server.ts";

// Every browser goes through the TLS proxy (e2e/tls-proxy.ts), as production would.
export default defineConfig({
  testDir: "e2e",
  globalSetup: "./e2e/global-setup.ts",
  workers: 4,
  forbidOnly: !!process.env.CI,
  reporter: process.env.CI ? "github" : "list",
  // A trace of each failure lands in test-results/, which CI keeps.
  use: { baseURL: BASE, ignoreHTTPSErrors: true, trace: "retain-on-failure" },
  projects: [
    // Against the empty install, so it runs before anything else makes an account.
    { name: "setup", testMatch: "setup.spec.ts", use: { ...devices["Desktop Chrome"] } },
    { name: "seed", testMatch: "seed.setup.ts", dependencies: ["setup"] },
    { name: "chromium", testIgnore: "setup.spec.ts", use: { ...devices["Desktop Chrome"] }, dependencies: ["seed"] },
    // Per pull request, Firefox runs only the tests tagged @cross; the weekly run takes the rest.
    // WebKit runs every test on each pull request.
    // These run setup.spec.ts too, each on an empty install of its own.
    { name: "firefox", grep: /@cross/, use: { ...devices["Desktop Firefox"] }, dependencies: ["seed"] },
    { name: "firefox-full", use: { ...devices["Desktop Firefox"] }, dependencies: ["seed"] },
    { name: "webkit", use: { ...devices["Desktop Safari"] }, dependencies: ["seed"] },
  ],
});

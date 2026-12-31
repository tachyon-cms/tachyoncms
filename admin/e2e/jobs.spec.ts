import { request } from "@playwright/test";
import { ADMIN, PASSWORD, expect, expectAccessible, ownInstall, signIn, tab, test } from "./fixtures.ts";
import { seedFailedJob, seedQueuedJob } from "./jobs.ts";

// Tools › Jobs (spec D2, D5) on an install of its own: the jobs list is install-wide, so the
// shared install's other tests would change its rows and counts under it.
test.describe("Tools › Jobs", { tag: "@cross" }, () => {
  let own: Awaited<ReturnType<typeof ownInstall>> | undefined;
  let base = "";

  test.beforeAll(async () => {
    own = await ownInstall();
    base = own.base;
    const api = await request.newContext({ ignoreHTTPSErrors: true });
    const made = await api.post(`${base}/api/setup`, { data: { ...ADMIN, password: PASSWORD, token: own.setupToken }, headers: { origin: base } });
    expect(made.status(), await made.text()).toBe(201);
    await api.dispose();
    // A job whose server stopped mid-run on its second of five attempts, two hours ago.
    seedFailedJob(own.db, { kind: "image_sizes", errorCode: "lease_lost", attempts: 2, maxAttempts: 5, finishedAgo: "2 hours", createdBy: ADMIN.email });
  });
  test.afterAll(async () => {
    await own?.stop();
  });

  const killed = (page: import("@playwright/test").Page) =>
    page.getByRole("table", { name: "Failed jobs" }).getByRole("row").filter({ has: page.getByRole("rowheader", { name: /^Image sizes/ }) });

  test("a killed job shows as failed with its attempts", async ({ page }) => {
    await signIn(page, { email: ADMIN.email }, base);
    await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Jobs" }).click();
    // Something failed this week, so it opens on Failed.
    await expect(page).toHaveURL(`${base}/admin/tools/jobs/`);
    await expect(page.getByRole("link", { name: "Failed (1)" })).toHaveAttribute("aria-current", "page");
    const row = killed(page);
    await expect(row.getByRole("cell")).toHaveText(["Failed", /^Failed 2\s?h/, "2 of 5", ADMIN.email]);
    await expectAccessible(page);
  });

  test("Tools › Jobs at 320 px", async ({ page }) => {
    await page.setViewportSize({ width: 320, height: 800 });
    await signIn(page, { email: ADMIN.email }, base);
    await page.goto(`${base}/admin/tools/jobs/`);
    await expect(killed(page)).toBeVisible();
    // Rows stack: neither the page nor the table's own scrolling box scrolls sideways (WCAG
    // 1.4.10). A header hidden by clip-path alone still widens the box.
    const wide = (el: Element) => ({ scroll: el.scrollWidth, client: el.clientWidth });
    const pageBox = await page.evaluate(() => ({ scroll: document.documentElement.scrollWidth, client: document.documentElement.clientWidth }));
    expect(pageBox.scroll).toBeLessThanOrEqual(pageBox.client);
    const tableBox = await page.getByRole("region", { name: "Failed jobs" }).evaluate(wide);
    expect(tableBox.scroll).toBeLessThanOrEqual(tableBox.client);
    await expectAccessible(page);
  });

  test("filter Failed and open Details by keyboard", async ({ page }) => {
    await signIn(page, { email: ADMIN.email }, base);
    await page.goto(`${base}/admin/tools/jobs/?state=all`);
    await expect(page.getByRole("table", { name: "All jobs" })).toBeVisible();
    const failed = page.getByRole("link", { name: "Failed (1)" });
    // From the All link, a few stops on. All counts the server's own jobs too (its sweeps).
    await page.getByRole("link", { name: /^All \(\d+\)$/ }).focus();
    for (let i = 0; i < 5 && !(await failed.evaluate((a) => a === document.activeElement)); i++) await tab(page);
    await expect(failed).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page).toHaveURL(`${base}/admin/tools/jobs/?state=failed`);
    const details = killed(page).getByRole("button", { name: /^Details/ });
    for (let i = 0; i < 10 && !(await details.evaluate((b) => b === document.activeElement)); i++) await tab(page);
    await expect(details).toBeFocused();
    await expect(details).toHaveAttribute("aria-expanded", "false");
    await page.keyboard.press("Enter");
    await expect(details).toHaveAttribute("aria-expanded", "true");
    const panel = page.locator(`#${await details.getAttribute("aria-controls")}`);
    await expect(panel).toContainText("The server stopped while it ran.");
    await expect(panel).toContainText("Gave up after attempt 2.");
    await expectAccessible(page);
  });

  test("a failure shows in the sidebar and on the Dashboard until dismissed", async ({ page }) => {
    await signIn(page, { email: ADMIN.email }, base);
    const jobs = page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: /^Jobs/ });
    await expect(jobs).toHaveAccessibleName("Jobs, 1 failed");
    const notice = page.getByRole("main").locator(".banner").filter({ hasText: "failed in the last 7 days" });
    await expect(notice).toContainText("1 job failed in the last 7 days.");
    // Read out through the layout's region; Review jobs and Dismiss stay outside it.
    await expect(page.getByRole("status").filter({ hasText: "1 job failed in the last 7 days." })).toHaveCount(1);
    await expect(notice.getByRole("link", { name: "Review jobs" })).toHaveAttribute("href", "/admin/tools/jobs/?state=failed");
    await expectAccessible(page);
    await page.setViewportSize({ width: 320, height: 800 });
    await expectAccessible(page);
    await page.setViewportSize({ width: 1280, height: 720 });
    await notice.getByRole("button", { name: "Dismiss" }).click();
    await expect(notice).toHaveCount(0);
    await expect(jobs).toHaveAccessibleName("Jobs");
    // The mark outlives the page: read again, the same failure counts as seen.
    await page.reload();
    await expect(page.getByRole("heading", { name: "Dashboard" })).toBeVisible();
    await expect(jobs).toHaveAccessibleName("Jobs");
    await expect(notice).toHaveCount(0);
  });

  // Last: it adds a failed job, which the tests above count.
  test("retry a failed job and cancel a queued one by keyboard alone", async ({ page }) => {
    seedFailedJob(own!.db, { kind: "hash_files", errorCode: "storage", attempts: 5, maxAttempts: 5, finishedAgo: "1 hour", createdBy: ADMIN.email });
    seedQueuedJob(own!.db, { kind: "schema_preview", dueIn: "1 day", createdBy: ADMIN.email });
    /** Tabs on until `target` has focus, at most `stops` times. */
    const tabTo = async (target: import("@playwright/test").Locator, stops = 15) => {
      for (let i = 0; i < stops && !(await target.evaluate((el) => el === document.activeElement)); i++) await tab(page);
      await expect(target).toBeFocused();
    };
    const row = (table: string, name: RegExp) => page.getByRole("table", { name: table }).getByRole("row").filter({ has: page.getByRole("rowheader", { name }) });
    await signIn(page, { email: ADMIN.email }, base);
    await page.goto(`${base}/admin/tools/jobs/?state=failed`);
    const fingerprints = row("Failed jobs", /^File fingerprints/);
    const retry = fingerprints.getByRole("button", { name: /^Retry/ });
    const actions = fingerprints.locator(".row-actions");
    // At 1280 px with a mouse, a row's actions hide until it's hovered or focused, and take no click.
    await page.mouse.move(0, 0);
    await expect(actions).toHaveCSS("opacity", "0");
    await expect(actions).toHaveCSS("pointer-events", "none");
    await page.getByRole("link", { name: /^Failed \(\d+\)$/ }).focus();
    await tabTo(retry);
    await expect(actions).toHaveCSS("opacity", "1");
    await expect(actions).toHaveCSS("pointer-events", "auto");
    await page.keyboard.press("Enter");
    await expect(page.getByRole("main").getByRole("status")).toHaveText("Retried. It runs next.");
    // Queued now, it leaves Failed on the re-read: focus goes to the row beside it.
    await expect(fingerprints).toHaveCount(0);
    await expect(killed(page).getByRole("rowheader")).toBeFocused();
    await expect(page.getByRole("main").getByRole("status")).toHaveText("Retried. It runs next.");

    await page.goto(`${base}/admin/tools/jobs/?state=all`);
    const preview = row("All jobs", /^Content type preview/);
    const cancel = preview.getByRole("button", { name: /^Cancel/ });
    await page.getByRole("link", { name: /^All \(\d+\)$/ }).focus();
    await tabTo(cancel);
    await page.keyboard.press("Enter");
    const dialog = page.getByRole("dialog", { name: "Cancel this job?" });
    await expect(dialog).toContainText("It won't run. A scheduled publish is unscheduled.");
    // The safe button first, so an Enter too many keeps the job.
    await expect(dialog.getByRole("button", { name: "Keep it" })).toBeFocused();
    await expectAccessible(page);
    await page.setViewportSize({ width: 320, height: 800 });
    await expectAccessible(page);
    await page.setViewportSize({ width: 1280, height: 720 });
    await tab(page);
    await expect(dialog.getByRole("button", { name: "Cancel job" })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(dialog).toHaveCount(0);
    await expect(page.getByRole("main").getByRole("status")).toHaveText("Cancelled.");
    await expect(preview.getByRole("cell").first()).toHaveText("Cancelled");
    await expect(preview.getByRole("rowheader")).toBeFocused();
  });
});

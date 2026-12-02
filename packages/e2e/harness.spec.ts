import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import { ADMIN, EVIL } from "./origins.ts";

type Logged = { authorization?: string; body: unknown; status: number };

const requests = async (page: Page): Promise<Logged[]> =>
  (await page.request.get(`${ADMIN}/requests`)).json();

const change = (data: Record<string, unknown>) => ({
  type: "tachyon-live-preview",
  collection: "pages",
  id: "p1",
  data,
});
const token = (t: string) => ({
  type: "tachyon-live-preview-token",
  token: t,
  expiresAt: new Date(Date.now() + 600_000).toISOString(),
});

/** Opens the admin page at `origin`, framing the site page `name`, and returns its frame. */
async function open(page: Page, name: string, origin = ADMIN) {
  await page.goto(`${origin}/admin.html?page=${name}`);
  const site = page.frameLocator("#site");
  await expect(site.locator("#title")).toHaveText("Stored title");
  const post = (msg: unknown) => page.evaluate((m) => (window as any).post(m), msg);
  return { site, post };
}

const readies = (page: Page) => page.evaluate(() => (window as any).readies as number);

test.beforeEach(async ({ request }) => {
  await request.post(`${ADMIN}/reset`);
});

test("messages from a foreign origin are ignored", async ({ page }) => {
  const { site, post } = await open(page, "vanilla", EVIL);
  await post(token("tcp_good_evil"));
  await post(change({ title: "Forged" }));
  await page.waitForTimeout(500);
  await expect(site.locator("#title")).toHaveText("Stored title");
  await expect(site.locator("#loading")).toHaveText("true");
  expect(await requests(page)).toEqual([]);
  // `ready` named the admin's origin, so it never reached this one.
  expect(await readies(page)).toBe(0);
});

test("data sent before the token is applied once the token lands", async ({ page }) => {
  const { site, post } = await open(page, "vanilla");
  await expect.poll(() => readies(page)).toBe(1);
  await post(change({ title: "Typed before the token" }));
  await page.waitForTimeout(400);
  expect(await requests(page)).toEqual([]);
  await expect(site.locator("#title")).toHaveText("Stored title");

  await post(token("tcp_good_1"));
  await expect(site.locator("#title")).toHaveText("Typed before the token");
  // Populated by the server, to the page's depth.
  await expect(site.locator("#author")).toHaveText("Ada");
  await expect(site.locator("#loading")).toHaveText("false");
  expect(await requests(page)).toEqual([
    { authorization: "Bearer tcp_good_1", body: { data: { title: "Typed before the token" }, depth: 1 }, status: 200 },
  ]);
});

test("a 401 waits for the rotated token", async ({ page }) => {
  const { site, post } = await open(page, "vanilla");
  await post(token("tcp_expired_1"));
  await post(change({ title: "After rotation" }));
  await expect.poll(async () => (await requests(page)).length).toBe(1);
  await page.waitForTimeout(400);
  await expect(site.locator("#title")).toHaveText("Stored title");
  expect(await requests(page)).toHaveLength(1);

  await post(token("tcp_good_2"));
  await expect(site.locator("#title")).toHaveText("After rotation");
  expect((await requests(page)).map((r) => [r.authorization, r.status])).toEqual([
    ["Bearer tcp_expired_1", 401],
    ["Bearer tcp_good_2", 200],
  ]);
});

test("the React binding renders merged data and refreshes on save", async ({ page }) => {
  const { site, post } = await open(page, "react");
  await expect(site.locator("#loading")).toHaveText("true");
  await post(token("tcp_good_1"));
  await post(change({ title: "From React" }));
  await expect(site.locator("#title")).toHaveText("From React");
  await expect(site.locator("#author")).toHaveText("Ada");
  await expect(site.locator("#loading")).toHaveText("false");

  await post({ type: "tachyon-document-event", collection: "pages", id: "p1", operation: "update" });
  await expect(site.locator("#refreshes")).toHaveText("1");
});

test("RefreshRouteOnSave ignores a foreign origin's document events", async ({ page }) => {
  const { site, post } = await open(page, "react", EVIL);
  await post({ type: "tachyon-document-event", collection: "pages", id: "p1", operation: "update" });
  await page.waitForTimeout(300);
  await expect(site.locator("#refreshes")).toHaveText("0");
});

test("the Vue binding renders merged data", async ({ page }) => {
  const { site, post } = await open(page, "vue");
  await expect(site.locator("#loading")).toHaveText("true");
  await post(token("tcp_good_1"));
  await post(change({ title: "From Vue" }));
  await expect(site.locator("#title")).toHaveText("From Vue");
  await expect(site.locator("#author")).toHaveText("Ada");
  await expect(site.locator("#loading")).toHaveText("false");
});

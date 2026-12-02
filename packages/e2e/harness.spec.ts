import { expect, test } from "@playwright/test";
import type { Page } from "@playwright/test";
import { ADMIN, EVIL, SITE, STORED } from "./origins.ts";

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

/** The site page's frame, where `window.control` and `window.listeners` live. */
const siteFrame = (page: Page, name: string) => page.frame({ url: new RegExp(`/${name}\\.html$`) })!;
const listeners = (page: Page, name: string) =>
  siteFrame(page, name).evaluate(() => (window as any).listeners.size as number);
const set = (page: Page, name: string, patch: Record<string, unknown>) =>
  siteFrame(page, name).evaluate((p) => (window as any).control.set(p), patch);

for (const name of ["react", "vue"]) {
  test.describe(`the ${name} binding`, () => {
    test("leaves no listener on unmount, and sends nothing after", async ({ page }) => {
      const { site, post } = await open(page, name);
      await expect.poll(() => readies(page)).toBe(1);
      expect(await listeners(page, name)).toBeGreaterThan(0);
      await siteFrame(page, name).evaluate(() => (window as any).control.unmount());
      expect(await listeners(page, name)).toBe(0);
      await post(token("tcp_good_1"));
      await post(change({ title: "After unmount" }));
      await page.waitForTimeout(400);
      expect(await requests(page)).toEqual([]);
      await expect(site.locator("#title")).toHaveCount(0);
    });

    test("subscribes again when depth changes", async ({ page }) => {
      const { site, post } = await open(page, name);
      await post(token("tcp_good_1"));
      await post(change({ title: "Depth one" }));
      await expect(site.locator("#author")).toHaveText("Ada");
      const before = await listeners(page, name);

      await set(page, name, { depth: 0 });
      // A new subscription says ready again, and the admin answers with a token.
      await expect.poll(() => readies(page)).toBe(2);
      expect(await listeners(page, name)).toBe(before);
      await post(token("tcp_good_2"));
      await post(change({ title: "Depth zero" }));
      await expect(site.locator("#title")).toHaveText("Depth zero");
      await expect(site.locator("#author")).toHaveText("a1");
      expect((await requests(page)).map((r) => [r.authorization, r.body])).toEqual([
        ["Bearer tcp_good_1", { data: { title: "Depth one" }, depth: 1 }],
        ["Bearer tcp_good_2", { data: { title: "Depth zero" }, depth: 0 }],
      ]);
    });

    test("drops the old admin, and its answer, when serverURL changes", async ({ page }) => {
      const { site, post } = await open(page, name);
      await post(token("tcp_good_1"));
      await post(change({ title: "From the old admin" }));
      await expect(site.locator("#title")).toHaveText("From the old admin");
      const before = await listeners(page, name);
      await set(page, name, { serverURL: EVIL });
      await expect(site.locator("#title")).toHaveText("Stored title");
      await expect(site.locator("#loading")).toHaveText("true");
      expect(await listeners(page, name)).toBe(before);
      await post(token("tcp_good_2"));
      await post(change({ title: "Still the old admin" }));
      await page.waitForTimeout(400);
      expect(await requests(page)).toHaveLength(1);
      await expect(site.locator("#title")).toHaveText("Stored title");
      // `ready` named the new origin, so the old admin never heard it.
      expect(await readies(page)).toBe(1);
    });

    test("shows a new initialData until live data comes, then keeps the live data", async ({ page }) => {
      const { site, post } = await open(page, name);
      await set(page, name, { initialData: { ...STORED, title: "Next page" } });
      await expect(site.locator("#title")).toHaveText("Next page");
      await expect(site.locator("#loading")).toHaveText("true");

      await post(token("tcp_good_1"));
      await post(change({ title: "Live" }));
      await expect(site.locator("#title")).toHaveText("Live");
      await set(page, name, { initialData: { ...STORED, title: "Ignored" } });
      await page.waitForTimeout(200);
      await expect(site.locator("#title")).toHaveText("Live");

      // Another document: its own initialData, not the last one's merged copy.
      await set(page, name, { initialData: { ...STORED, id: "p2", title: "Post B" } });
      await expect(site.locator("#title")).toHaveText("Post B");
      await expect(site.locator("#loading")).toHaveText("true");
    });

    test("shows every answer when initialData has no id", async ({ page }) => {
      const { site, post } = await open(page, name);
      // A global before its first save, or a query that leaves `id` out.
      const { id: _, ...noId } = STORED;
      await set(page, name, { initialData: { ...noId, title: "No id" } });
      await expect(site.locator("#title")).toHaveText("No id");
      await expect(site.locator("#loading")).toHaveText("true");
      await post(token("tcp_good_1"));
      // The answer carries the stored id, p1.
      await post(change({ title: "Live without an id" }));
      await expect(site.locator("#title")).toHaveText("Live without an id");
      await expect(site.locator("#loading")).toHaveText("false");
    });

    test("doesn't subscribe again when an option's value stays the same", async ({ page }) => {
      await open(page, name);
      await expect.poll(() => readies(page)).toBe(1);
      await set(page, name, { serverURL: ADMIN, depth: 1 });
      await page.waitForTimeout(300);
      expect(await readies(page)).toBe(1);
    });

    test("a bad option in the admin is reported once, and the page stays up", async ({ page }) => {
      const errors: string[] = [];
      page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
      page.on("pageerror", (e) => errors.push(`uncaught: ${e.message}`));
      const { site, post } = await open(page, name);
      await set(page, name, { serverURL: `${ADMIN}/admin` });
      await expect(site.locator("#loading")).toHaveText("false");
      await post(token("tcp_good_1"));
      await post(change({ title: "Not merged" }));
      await post({ type: "tachyon-document-event", collection: "pages", id: "p1", operation: "update" });
      await page.waitForTimeout(400);
      await expect(site.locator("#title")).toHaveText("Stored title");
      expect(await listeners(page, name)).toBe(0);
      // useLivePreview, and RefreshRouteOnSave on the React page; nothing per message.
      expect(errors).toHaveLength(name === "react" ? 2 : 1);
      expect(errors.every((e) => e.includes("serverURL must be an origin"))).toBe(true);

      // With onError, that's where it goes instead.
      await set(page, name, { serverURL: ADMIN, apiRoute: "api", report: true });
      await expect
        .poll(() => siteFrame(page, name).evaluate(() => (window as any).reported as string[]))
        .toEqual([expect.stringContaining("apiRoute must be a path")]);
      await expect(site.locator("#title")).toHaveText("Stored title");
      expect(errors).toHaveLength(name === "react" ? 2 : 1);

      // Fixing the option listens again: loading until an answer, then the answer.
      await set(page, name, { apiRoute: "/api" });
      await expect(site.locator("#loading")).toHaveText("true");
      await post(token("tcp_good_2"));
      await post(change({ title: "Recovered" }));
      await expect(site.locator("#title")).toHaveText("Recovered");
      await expect(site.locator("#loading")).toHaveText("false");
      expect(errors).toHaveLength(name === "react" ? 2 : 1);
    });

    test("isn't loading on a page the admin doesn't embed", async ({ page }) => {
      await page.goto(`${SITE}/${name}.html`);
      await expect(page.locator("#title")).toHaveText("Stored title");
      await expect(page.locator("#loading")).toHaveText("false");
    });

    test("neither listens nor checks options on a page the admin doesn't embed", async ({ page }) => {
      const errors: string[] = [];
      page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
      page.on("pageerror", (e) => errors.push(`uncaught: ${e.message}`));
      await page.goto(`${SITE}/${name}.html`);
      await expect(page.locator("#title")).toHaveText("Stored title");
      expect(await page.evaluate(() => (window as any).listeners.size)).toBe(0);
      await page.evaluate(() => (window as any).control.set({ serverURL: "not a url" }));
      await page.waitForTimeout(200);
      await expect(page.locator("#title")).toHaveText("Stored title");
      expect(await page.evaluate(() => (window as any).listeners.size)).toBe(0);
      expect(errors).toEqual([]);
    });
  });
}

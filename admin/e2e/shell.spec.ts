import type { Page } from "@playwright/test";
import { request } from "@playwright/test";
import {
  ADMIN,
  PASSWORD,
  USERS,
  accountMenu,
  apiAs,
  expect,
  expectAccessible,
  newUser,
  ownInstall,
  shiftTab,
  signIn,
  test,
} from "./fixtures.ts";

const sidebar = (page: Page) => page.getByRole("navigation", { name: "Main" });
const glance = (page: Page) => page.getByRole("region", { name: "At a glance" });

test.describe("the shell", { tag: "@cross" }, () => {
  test("Viewer sees no Add new; Editor does; current item has aria-current=page", async ({ page, newContext }) => {
    await signIn(page, "viewer");
    await expect(accountMenu(page)).toHaveText(`${USERS.viewer.name} (Viewer)`);
    await expect(sidebar(page).getByRole("link", { name: "Dashboard" })).toHaveAttribute("aria-current", "page");
    await expect(sidebar(page).getByRole("link", { name: "Articles" })).not.toHaveAttribute("aria-current");
    await expect(glance(page).getByRole("link", { name: /^\d+ Articles$/ })).toBeVisible();
    await expect(glance(page).getByRole("link", { name: /^(Add new|Upload)$/ })).toHaveCount(0);
    await expect(page.getByRole("region", { name: "Recently edited" })).toBeVisible();
    await expectAccessible(page);

    const editor = await (await newContext()).newPage();
    await signIn(editor, "editor");
    await expect(glance(editor).getByRole("link", { name: "Add new" }).first()).toBeVisible();
    await expect(glance(editor).getByRole("link", { name: "Upload" })).toHaveAttribute("href", "/admin/collections/library/new/");
  });

  test("under 960 px the sidebar opens from Menu", async ({ page }) => {
    await page.setViewportSize({ width: 800, height: 900 });
    await signIn(page, "editor");
    await expect(sidebar(page)).toBeHidden();
    await page.getByRole("button", { name: "Menu" }).click();
    await expect(sidebar(page)).toBeVisible();
    // The seeded Products: create-delete.spec and keyboard.spec make other types named so.
    await expect(sidebar(page).locator('a[href$="collections/products/"]')).toHaveText("Products");
    await expectAccessible(page);
    await page.keyboard.press("Escape");
    await expect(sidebar(page)).toBeHidden();
  });

  test("widening past 960 px with the slide-over open leaves the normal sidebar", async ({ page }) => {
    await page.setViewportSize({ width: 800, height: 900 });
    await signIn(page, "editor");
    await page.getByRole("button", { name: "Menu" }).click();
    await expect(sidebar(page)).toBeVisible();
    await page.setViewportSize({ width: 1280, height: 900 });
    await expect.poll(() => page.locator("#sidebar").evaluate((n) => n.matches(":popover-open"))).toBe(false);
    await expect(sidebar(page)).toBeVisible();
    // Nothing covers the page: a click reaches the content.
    await glance(page).getByRole("link", { name: /Articles$/ }).click({ trial: true, timeout: 2000 });
  });

  test("focus moving up a scrolled page stays below the top bar", async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 260 });
    await signIn(page, "editor");
    const links = glance(page).getByRole("link");
    await expect(links).toHaveCount(16);
    const first = links.first();
    // The first row just under the top edge, where the sticky bar covers it.
    await first.evaluate((n) => scrollTo(0, n.getBoundingClientRect().top + scrollY - 10));
    await links.nth(1).evaluate((n) => (n as HTMLElement).focus({ preventScroll: true }));
    await shiftTab(page);
    await expect(first).toBeFocused();
    const bar = (await page.getByRole("banner").boundingBox())!;
    expect((await first.boundingBox())!.y).toBeGreaterThanOrEqual(bar.y + bar.height);
  });

  test("a Viewer who can read nothing gets empty panels, not the install hint", async ({ page }) => {
    await page.route(
      (url) => url.pathname === "/api/access",
      (r) => r.fulfill({ json: { collections: {}, globals: {}, schemas: false, users: false } }),
    );
    await signIn(page, "viewer");
    await expect(page.getByText("Recently edited")).toBeVisible();
    await expect(page.getByText("Nothing has been edited yet.")).toBeVisible();
    await expect(page.getByText("tachyon schema apply")).toHaveCount(0);
    await expect(glance(page).getByRole("listitem")).toHaveCount(0);
    await expectAccessible(page);
  });

  test("dashboard counts cap at 8 collections", async ({ page }) => {
    const asked = new Set<string>();
    page.on("request", (r) => {
      const url = new URL(r.url());
      if (/^\/api\/[^/]+$/.test(url.pathname) && url.searchParams.has("limit")) asked.add(url.pathname);
    });
    await signIn(page, "editor");
    // The first 8 sidebar collections, in its order: on the seeded install six ungrouped, then
    // Media, then Shop's first by name, with Shop's Products only in the sidebar. A type
    // another test has made shows here too, so the 8 are read from the sidebar.
    await expect(glance(page).getByRole("listitem")).toHaveCount(8);
    await expect(sidebar(page).locator('a[href$="collections/products/"]')).toHaveText("Products");
    await expect(sidebar(page).getByRole("link", { name: "Redirects" })).toHaveCount(0);
    const listed = await sidebar(page)
      .locator('a[href*="collections/"]')
      .evaluateAll((links) => links.map((a) => new URL((a as HTMLAnchorElement).href).pathname.match(/^\/admin\/collections\/([^/]+)\/$/)?.[1]));
    const first = listed.filter((slug): slug is string => !!slug && slug !== "users").slice(0, 8);
    expect(first).toHaveLength(8);
    await expect.poll(() => asked.size).toBe(8);
    expect([...asked].sort()).toEqual(first.map((slug) => `/api/${slug}`).sort());
    expect(asked).not.toContain("/api/products");
  });

  test("a 404 for a sidebar collection shows the content-model banner", async ({ page }) => {
    const gone = (url: URL) => url.pathname === "/api/events";
    await page.route(gone, (r) =>
      r.fulfill({ status: 404, contentType: "application/problem+json", body: JSON.stringify({ title: "Not found", status: 404 }) }),
    );
    await signIn(page, "editor");
    const banner = page.getByRole("alert").filter({ hasText: "The content model changed since this page loaded. Reload to see it." });
    await expect(banner).toBeVisible();
    await expectAccessible(page);
    await page.unroute(gone);
    await banner.getByRole("button", { name: "Reload" }).click();
    // "1 Event" once another test has made exactly one.
    await expect(glance(page).getByRole("link", { name: /^\d+ Events?$/ })).toBeVisible();
    await expect(page.getByRole("alert")).toHaveCount(0);
  });

  test("a missing chunk offers a reload", async ({ page }) => {
    await page.goto("/admin/sign-in/");
    await page.getByLabel("Email").fill(USERS.editor.email);
    await page.getByLabel("Password", { exact: true }).fill(PASSWORD);
    // The dashboard's code is gone from the server, as after an upgrade.
    await page.route("**/_app/immutable/nodes/**", (r) => r.fulfill({ status: 404 }));
    await page.getByRole("button", { name: "Sign in" }).click();
    const banner = page.getByRole("alert").filter({ hasText: "The admin was updated since this page loaded. Reload to continue." });
    await expect(banner).toBeVisible();
    await page.unrouteAll();
    await banner.getByRole("button", { name: "Reload" }).click();
    await expect(page.getByRole("heading", { name: "Dashboard", level: 1 })).toBeVisible();
  });

  test("an Admin with only a global is offered both actions", async ({ page }) => {
    const own = await ownInstall();
    try {
      const anon = await request.newContext({ baseURL: own.base, ignoreHTTPSErrors: true, extraHTTPHeaders: { origin: own.base } });
      const made = await anon.post("/api/setup", { data: { ...ADMIN, password: PASSWORD, token: own.setupToken } });
      expect(made.status(), await made.text()).toBe(201);
      await anon.dispose();
      const admin = await apiAs(ADMIN.email, PASSWORD, own.base);
      const site = await admin.post("/api/admin/collections", {
        data: { slug: "site", kind: "global", labels: { singular: "Site", plural: "Site" }, fields: [{ name: "siteName", type: "text" }] },
      });
      expect(site.status(), await site.text()).toBe(201);
      await admin.dispose();

      await signIn(page, { email: ADMIN.email }, own.base);
      // D2: a global isn't a collection, so the empty state and both its actions stay.
      await expect(page.getByText("Nothing here yet. Create a content type or start from a template.")).toBeVisible();
      await expect(page.getByRole("link", { name: "Create a content type" })).toHaveAttribute("href", "/admin/content-types/new/?kind=collection");
      await expect(page.getByText("tachyon schema apply")).toHaveCount(0);
      await expect(page.getByRole("link", { name: "start from a template" })).toHaveAttribute("href", "/admin/content-types/?template");
      await expectAccessible(page);
    } finally {
      await own.stop();
    }
  });

  test("an Admin on an empty install sees the template link; an Editor doesn't", async ({ page, newContext }) => {
    test.setTimeout(60_000);
    const own = await ownInstall();
    try {
      const anon = await request.newContext({ baseURL: own.base, ignoreHTTPSErrors: true, extraHTTPHeaders: { origin: own.base } });
      const made = await anon.post("/api/setup", { data: { ...ADMIN, password: PASSWORD, token: own.setupToken } });
      expect(made.status(), await made.text()).toBe(201);
      await anon.dispose();
      const admin = await apiAs(ADMIN.email, PASSWORD, own.base);
      const editor = await newUser(admin, "editor");
      await admin.dispose();

      const other = await (await newContext()).newPage();
      await signIn(other, editor, own.base);
      await expect(other.getByText("Nothing here yet. Create a collection with tachyon schema apply.")).toBeVisible();
      await expect(other.getByRole("link", { name: "start from a template" })).toHaveCount(0);
      await expect(other.getByRole("link", { name: "Create a content type" })).toHaveCount(0);

      await signIn(page, { email: ADMIN.email }, own.base);
      await expect(page.getByText("Nothing here yet. Create a content type or start from a template.")).toBeVisible();
      await expect(page.getByRole("link", { name: "Create a content type" })).toHaveAttribute("href", "/admin/content-types/new/?kind=collection");
      await expectAccessible(page);
      await expect(page.getByRole("link", { name: "start from a template" })).toHaveAttribute("href", "/admin/content-types/?template");
    } finally {
      await own.stop();
    }
  });
});

import type { Page } from "@playwright/test";
import { request } from "@playwright/test";
import { ADMIN, PASSWORD, apiAs, expect, expectAccessible, ownInstall, signIn, test } from "./fixtures.ts";

const sidebar = (page: Page) => page.getByRole("navigation", { name: "Main" });
const types = (page: Page) => page.getByRole("region", { name: "Content types" });
const tabs = (page: Page) => page.getByRole("navigation", { name: "Edit fields" });
const typeRow = (page: Page, name: string) => types(page).getByRole("row").filter({ has: page.getByRole("rowheader", { name, exact: true }) });

test.describe("content types", { tag: "@cross" }, () => {
  test("an Admin reaches Content types from the sidebar and Edit fields", async ({ page }) => {
    // The shared install's list grows with every builder test, and Firefox's axe pass over it is slow.
    test.setTimeout(90_000);
    await signIn(page, "admin");
    await sidebar(page).getByRole("link", { name: "Content types" }).click();
    await expect(page).toHaveURL(/\/admin\/content-types\/$/);
    await expect(page.getByRole("heading", { name: "Content types", level: 1 })).toBeVisible();
    // Hidden from the sidebar, still here; folders isn't.
    await expect(typeRow(page, "Redirects")).toBeVisible();
    await expect(typeRow(page, "Settings")).toContainText("Settings (one page)");
    await expect(typeRow(page, "Settings")).toContainText("–");
    await expect(typeRow(page, "Library")).toContainText("Files");
    await expect(typeRow(page, "Users")).toContainText("Built in");
    await expect(typeRow(page, "Folders")).toHaveCount(0);
    // Other tests make hidden collections labelled Articles too, so this one is found by its slug.
    const articles = types(page).getByRole("row").filter({ has: page.locator('a[href="/admin/content-types/edit/articles/?tab=fields"]') });
    await expect(articles.getByRole("cell").nth(2)).toHaveText(/^\d[\d,]*$/);
    await expect(typeRow(page, "Users").getByRole("cell").nth(2)).toHaveText("–");
    await expect(articles.getByRole("rowheader").getByRole("link", { name: "Articles", exact: true })).toBeVisible();
    await expectAccessible(page);

    const add = page.getByRole("button", { name: "Add new" });
    // By keyboard: WebKit doesn't focus a clicked button, and Escape returns focus only from inside the menu.
    await add.focus();
    await page.keyboard.press("Enter");
    await expect(add).toHaveAttribute("aria-expanded", "true");
    await expect(page.getByRole("link", { name: "Settings (one page, like Site settings)" })).toHaveAttribute("href", "/admin/content-types/new/?kind=global");
    await expectAccessible(page);
    await page.keyboard.press("Escape");
    await expect(page.getByRole("link", { name: "Content (many items, like Posts)" })).toBeHidden();
    await expect(add).toBeFocused();
    // Tabbing out of the menu closes it, and focus stays where it went.
    await add.click();
    await page.getByRole("link", { name: "Reusable block (used inside Flexible content)" }).focus();
    await page.keyboard.press("Tab");
    await expect(page.getByRole("link", { name: "Content (many items, like Posts)" })).toBeHidden();
    await expect(add).not.toBeFocused();

    await page.goto("/admin/collections/articles/");
    await page.getByRole("link", { name: "Edit fields" }).click();
    await expect(page).toHaveURL(/\/admin\/content-types\/edit\/articles\/\?tab=fields$/);
    await expect(page.getByRole("heading", { name: "Articles › Edit fields", level: 1 })).toBeVisible();
    await expect(tabs(page).getByRole("link", { name: "Fields" })).toHaveAttribute("aria-current", "page");
    await expectAccessible(page);
  });

  test("an Editor sees no Content types, no Edit fields, and the refusal", async ({ page }) => {
    await signIn(page, "editor");
    await expect(sidebar(page).getByRole("link", { name: "Content types" })).toHaveCount(0);
    await page.goto("/admin/collections/articles/");
    await expect(page.getByRole("heading", { name: "Articles", level: 1 })).toBeVisible();
    await expect(page.getByRole("link", { name: "Edit fields" })).toHaveCount(0);
    await page.goto("/admin/content-types/");
    await expect(page.getByText("You don't have permission to change content types.")).toBeVisible();
    await expect(types(page)).toHaveCount(0);
    await expectAccessible(page);
  });

  test("a content type called new opens in the builder", async ({ page }) => {
    // Each browser project runs this against the same install, so whichever makes it first
    // leaves it for the rest: made outside the `admin` fixture, the test's end doesn't drop it.
    const api = await apiAs(ADMIN.email);
    const made = await api.post("/api/admin/collections", {
      data: { slug: "new", labels: { singular: "Newcomer", plural: "Newcomers" }, admin: { hidden: true }, fields: [{ name: "title", type: "text" }] },
    });
    if (made.status() !== 201) {
      expect(made.status(), await made.text()).toBe(409);
      expect(((await made.json()) as { code?: string }).code).toBe("taken");
    }
    await api.dispose();
    await signIn(page, "admin");
    await page.goto("/admin/content-types/");
    await typeRow(page, "Newcomers").getByRole("link", { name: "Edit fields" }).click();
    await expect(page).toHaveURL(/\/admin\/content-types\/edit\/new\/\?tab=fields$/);
    await expect(page.getByRole("heading", { name: "Newcomers › Edit fields", level: 1 })).toBeVisible();
    await expectAccessible(page);
    await tabs(page).getByRole("link", { name: "Settings" }).click();
    await expect(page).toHaveURL(/\/admin\/content-types\/edit\/new\/\?tab=settings$/);
    await expect(tabs(page).getByRole("link", { name: "Settings" })).toHaveAttribute("aria-current", "page");
  });

  test("the dashboard's empty state offers to create a content type", async ({ page }) => {
    const own = await ownInstall();
    try {
      const anon = await request.newContext({ baseURL: own.base, ignoreHTTPSErrors: true, extraHTTPHeaders: { origin: own.base } });
      const made = await anon.post("/api/setup", { data: { ...ADMIN, password: PASSWORD, token: own.setupToken } });
      expect(made.status(), await made.text()).toBe(201);
      await anon.dispose();

      await signIn(page, { email: ADMIN.email }, own.base);
      await page.getByRole("link", { name: "Create a content type" }).click();
      await expect(page).toHaveURL(/\/admin\/content-types\/new\/\?kind=collection$/);
      await expect(page.getByRole("heading", { name: "Add new", level: 1 })).toBeVisible();
      await expect(page.getByRole("textbox", { name: "Plural name" })).toBeVisible();
      await expectAccessible(page);
      await page.goto(`${own.base}/admin/content-types/`);
      await expect(typeRow(page, "Users")).toContainText("Built in");
      await expect(types(page).getByRole("row")).toHaveCount(2);
      await expectAccessible(page);
      await page.goto(`${own.base}/admin/content-types/new/?kind=block`);
      await expect(page.getByRole("heading", { name: "Add new", level: 1 })).toBeVisible();
      await expectAccessible(page);
    } finally {
      await own.stop();
    }
  });

  // R23: a template whose content types already exist is refused whole, and nothing is sent.
  test("on a Blog install the template dialog refuses Business and sends nothing", async ({ page }) => {
    test.setTimeout(90_000);
    const own = await ownInstall();
    try {
      const anon = await request.newContext({ baseURL: own.base, ignoreHTTPSErrors: true, extraHTTPHeaders: { origin: own.base } });
      const made = await anon.post("/api/setup", { data: { ...ADMIN, password: PASSWORD, token: own.setupToken } });
      expect(made.status(), await made.text()).toBe(201);
      await anon.dispose();

      // The dashboard's link opens the dialog on the Content types screen; Blog goes on from there.
      await signIn(page, { email: ADMIN.email }, own.base);
      await page.getByRole("link", { name: "start from a template" }).click();
      await expect(page).toHaveURL(/\/admin\/content-types\/\?template$/);
      let dialog = page.getByRole("dialog", { name: "Start from a template" });
      await expect(dialog.getByRole("group", { name: "Business" })).toContainText("Services");
      // Focus stays in the dialog as the list replaces the checking line.
      await expect(dialog.getByRole("button", { name: "Add Blog" })).toBeFocused();
      await expectAccessible(page);
      // Posts is made, but its answer is lost: Try again goes on from there, and finds Posts
      // stored as sent, rather than refusing what this run made.
      let losePosts = true;
      await page.route("**/api/admin/collections", async (route) => {
        if (losePosts && route.request().method() === "POST" && route.request().postDataJSON()?.slug === "posts") {
          losePosts = false;
          await route.fetch();
          return route.fulfill({ status: 500, contentType: "application/problem+json", body: JSON.stringify({ title: "Server error", status: 500, detail: "try later" }) });
        }
        return route.fallback();
      });
      await dialog.getByRole("button", { name: "Add Blog" }).click();
      const progress = dialog.getByRole("list", { name: "Blog starter progress" });
      await expect(progress).toBeFocused();
      await expect(dialog.getByRole("alert")).toContainText("Posts couldn't be added: try later");
      await expectAccessible(page);
      await dialog.getByRole("button", { name: "Try again" }).click();
      await expect(progress).toBeFocused();
      await expect(dialog.locator("p.done")).toHaveText("Your blog is ready to write in.");
      for (const label of ["Media", "Categories", "Pages", "Posts", "Site"])
        await expect(progress.getByRole("listitem").filter({ hasText: label })).toContainText("Added");
      await expectAccessible(page);
      await page.unrouteAll();
      await dialog.getByRole("button", { name: "Close" }).click();
      await expect(dialog).toHaveCount(0);
      // Taken off the address, so a reload doesn't open it again.
      await expect(page).toHaveURL(/\/admin\/content-types\/$/);
      await expect(typeRow(page, "Posts")).toBeVisible();
      // The sidebar has them without a reload.
      await expect(sidebar(page).getByRole("link", { name: "Posts", exact: true })).toBeVisible();

      const posts: string[] = [];
      page.on("request", (r) => r.method() === "POST" && r.url().includes("/api/admin/collections") && posts.push(r.url()));
      await page.getByRole("button", { name: "Start from a template" }).click();
      dialog = page.getByRole("dialog", { name: "Start from a template" });
      const business = dialog.getByRole("group", { name: "Business" });
      await expect(business).toContainText(
        "Business can't be added: this site already has media, pages and site. Templates are for a fresh site, or one without those content types.",
      );
      await expect(business.getByRole("button")).toHaveCount(0);
      // Every template clashes, so Close is the first thing to land on.
      await expect(dialog.getByRole("button", { name: "Close" })).toBeFocused();
      await expect(dialog.getByRole("button", { name: /^Add / })).toHaveCount(0);
      await expectAccessible(page);
      await dialog.getByRole("button", { name: "Close" }).click();
      await expect(page.getByRole("button", { name: "Start from a template" })).toBeFocused();
      expect(posts).toEqual([]);
    } finally {
      await own.stop();
    }
  });
});

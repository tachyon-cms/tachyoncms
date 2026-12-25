import type { APIRequestContext } from "@playwright/test";
import { USERS, apiAs, createAccount, everyKind, expect, expectAccessible, newUser, ownInstall, signIn, tab, test, uniqueTitle } from "./fixtures.ts";
import { png } from "./media.ts";

// Reflow (WCAG 1.4.10): at 320 CSS px wide no screen scrolls sideways. A list's table may
// scroll inside its own region (tables are exempt); the page itself may not.
test.use({ viewport: { width: 320, height: 640 } });

async function noSidewaysScroll(page: import("@playwright/test").Page) {
  const { scroll, inner } = await page.evaluate(() => ({ scroll: document.documentElement.scrollWidth, inner: window.innerWidth }));
  expect(scroll, `the page is ${scroll} px wide in a ${inner} px window`).toBeLessThanOrEqual(inner);
}

/**
 * Tabs from the top of `scope` (the page's main, or the open dialog) and fails unless every
 * visible control in it took focus somewhere inside the window's width. A radio group is one
 * stop, so one radio of each is enough; the arrows do the rest.
 */
async function everyControlReachable(page: import("@playwright/test").Page, scope: "main" | "dialog[open]") {
  await page.evaluate((scope) => {
    const w = window as unknown as { seen: Element[]; outside: string[] };
    w.seen = [];
    w.outside = [];
    (document.activeElement as HTMLElement | null)?.blur();
    // Tab starts from here: just before the scope.
    const root = document.querySelector(scope)!;
    const start = document.createElement("span");
    start.tabIndex = -1;
    root.prepend(start);
    start.focus();
    start.remove();
  }, scope);
  const missing = () =>
    page.evaluate((scope) => {
      const { seen } = window as unknown as { seen: Element[] };
      const root = document.querySelector(scope)!;
      const groups = new Set<string>();
      return [...root.querySelectorAll<HTMLElement>("a[href], button, input, select, textarea, [tabindex], [contenteditable=true]")]
        .filter((el) => el.tabIndex >= 0 && !(el as HTMLButtonElement).disabled && !el.closest("[inert], fieldset:disabled") && el.checkVisibility({ visibilityProperty: true }))
        .filter((el) => {
          if (!(el instanceof HTMLInputElement) || el.type !== "radio") return true;
          if (groups.has(el.name)) return false;
          groups.add(el.name);
          return !seen.some((s) => s instanceof HTMLInputElement && s.name === el.name);
        })
        .filter((el) => !seen.includes(el))
        .map((el) => `<${el.tagName.toLowerCase()}> "${el.getAttribute("aria-label") ?? el.textContent?.trim().slice(0, 40) ?? ""}"`);
    }, scope);
  // Each stop is looked at once the browser has scrolled it into view, a frame or two later.
  const stop = () =>
    page.evaluate(async () => {
      await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
      const w = window as unknown as { seen: Element[]; outside: string[] };
      const el = document.activeElement;
      if (!el || el === document.body) return;
      w.seen.push(el);
      const r = el.getBoundingClientRect();
      if (r.left < -0.5 || r.right > window.innerWidth + 0.5) w.outside.push(`<${el.tagName.toLowerCase()}> "${el.getAttribute("aria-label") ?? el.textContent?.trim().slice(0, 40) ?? ""}" at x ${Math.round(r.left)} to ${Math.round(r.right)}`);
    });
  // An empty scope would pass with nothing tabbed: the caller waits for what it checks first.
  expect(await missing(), "no controls to Tab to yet").not.toEqual([]);
  for (let i = 0; i < 400 && (i % 10 || (await missing()).length); i++) {
    await tab(page);
    await stop();
  }
  expect(await missing(), "controls Tab never reached").toEqual([]);
  expect(await page.evaluate(() => (window as unknown as { outside: string[] }).outside), "controls focused outside the window").toEqual([]);
}

async function made(admin: APIRequestContext, slug: string, data: Record<string, unknown>) {
  const res = await admin.post(`/api/${slug}`, { data });
  expect(res.status(), await res.text()).toBe(201);
  return ((await res.json()) as { id: string }).id;
}

async function upload(admin: APIRequestContext) {
  const res = await admin.post("/api/library", { multipart: { file: png("reflow.png") } });
  expect(res.status(), await res.text()).toBe(201);
  return ((await res.json()) as { id: string }).id;
}

const field = "main :is(input, select, textarea, [contenteditable])";

// Each screen, as an Admin: what it needs made first, and what shows once it has settled.
const screens: [string, (admin: APIRequestContext) => Promise<string>, string][] = [
  ["the dashboard", async () => "/admin/", "main h2"],
  ["a list with status tabs", async (a) => (await made(a, "articles", { title: uniqueTitle("Reflow") }), "/admin/collections/articles/"), "tbody tr"],
  ["the media library", async (a) => (await upload(a), "/admin/collections/library/"), "main a img"],
  ["a new document", async () => "/admin/collections/articles/new/", field],
  ["a new file", async () => "/admin/collections/library/new/", field],
  ["a global", async () => "/admin/globals/settings/", field],
  ["a screen that isn't there", async () => "/admin/collections/no-such-thing/", "main h1"],
  ["an edit screen with every simple field", async (a) => `/admin/collections/kinds/${await made(a, "kinds", { text: uniqueTitle("Reflow") })}/`, field],
  ["an edit screen with rows, tabs and groups", async (a) => `/admin/collections/layouts/${await made(a, "layouts", { title: uniqueTitle("Reflow"), needed: "x" })}/`, field],
  ["an edit screen with arrays and blocks", async (a) => `/admin/collections/menus/${await made(a, "menus", { title: uniqueTitle("Reflow") })}/`, field],
  ["an edit screen with rich text", async (a) => `/admin/collections/stories/${await made(a, "stories", { title: uniqueTitle("Reflow") })}/`, "main [contenteditable]"],
  ["an edit screen with relationships", async (a) => `/admin/collections/reviews/${await made(a, "reviews", { title: uniqueTitle("Reflow") })}/`, field],
  ["a file's edit screen", async (a) => `/admin/collections/library/${await upload(a)}/`, "main img"],
];

test.describe("320 px reflow", { tag: "@cross" }, () => {
  for (const [name, url, settled] of screens)
    test(name, async ({ page, admin }) => {
      const to = await url(admin);
      await signIn(page, "admin");
      await page.goto(to);
      await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
      await expect(page.locator(settled).first()).toBeVisible();
      await noSidewaysScroll(page);
    });

  test("Users, Roles and Account reflow at 320 px", async ({ page, admin }) => {
    const someone = await newUser(admin, "author");
    await signIn(page, "admin");
    for (const [url, settled] of [
      ["/admin/collections/users/", "main tbody tr"],
      ["/admin/collections/users/new/", "main input"],
      [`/admin/collections/users/${someone.id}/`, "main select"],
      ["/admin/settings/roles/", "main tbody tr"],
      ["/admin/account/", "main input"],
      ["/admin/account/security/", "main tbody tr"],
      ["/admin/account/keys/", "main h2"],
    ]) {
      await page.goto(url);
      await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
      await expect(page.locator(settled).first()).toBeVisible();
      await noSidewaysScroll(page);
    }
    // The widest dialog step 3 adds, and every control in it reachable inside the window.
    await page.goto("/admin/settings/roles/");
    await page.getByRole("main").getByRole("button", { name: "Add role" }).first().click();
    const dialog = page.getByRole("dialog", { name: "Add role" });
    await expect(dialog).toBeVisible();
    const box = (await dialog.boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(320);
    await everyControlReachable(page, "dialog[open]");
    await noSidewaysScroll(page);
  });

  test("History, Trash and the lock dialog reflow at 320 px", async ({ page, admin }) => {
    test.setTimeout(120_000);
    const slug = `reflow_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
    const res = await admin.post("/api/admin/collections", {
      data: { slug, labels: { singular: "Article", plural: "Articles" }, admin: { hidden: true }, versions: { drafts: true }, fields: [{ name: "title", type: "text", required: true }] },
    });
    expect(res.status(), await res.text()).toBe(201);
    const editor = await apiAs(USERS.editor.email);
    try {
      const title = uniqueTitle("Reflow");
      const id = await made(admin, slug, { title });
      const saved = await admin.patch(`/api/${slug}/${id}`, { data: { title: `${title} again` } });
      expect(saved.status(), await saved.text()).toBe(200);
      const trashed = await made(admin, slug, { title: uniqueTitle("Trashed") });
      expect((await admin.delete(`/api/${slug}/${trashed}`)).status()).toBe(204);
      await signIn(page, "admin");

      await page.goto(`/admin/collections/${slug}/${id}/history/`);
      await expect(page.getByRole("table", { name: /^Changes from / })).toBeVisible();
      await noSidewaysScroll(page);
      await everyControlReachable(page, "main");
      // Narrow, the button shows again under the comparison: the top one opens the same confirm.
      await page.getByRole("button", { name: "Restore this version" }).first().press("Enter");
      const restore = page.getByRole("dialog", { name: "Restore this version?" });
      await expect(restore).toBeVisible();
      await noSidewaysScroll(page);
      await everyControlReachable(page, "dialog[open]");
      await restore.getByRole("button", { name: "Cancel" }).press("Enter");

      await page.goto(`/admin/collections/${slug}/?status=trash`);
      await expect(page.locator("tbody tr").first()).toBeVisible();
      await noSidewaysScroll(page);
      await page.getByRole("button", { name: "Empty Trash" }).press("Enter");
      const empty = page.getByRole("dialog", { name: "Permanently delete the 1 document in the Trash? This can't be undone." });
      await expect(empty).toBeVisible();
      await noSidewaysScroll(page);
      await everyControlReachable(page, "dialog[open]");
      await empty.getByRole("button", { name: "Cancel" }).press("Enter");

      await page.goto(`/admin/collections/${slug}/trash/${trashed}/`);
      await expect(page.getByText(/^Deleted /)).toBeVisible();
      await noSidewaysScroll(page);
      await everyControlReachable(page, "main");

      // Someone else holds the post: the lock dialog.
      const held = await editor.post(`/api/${slug}/${id}/lock`, { data: {} });
      expect(held.status(), await held.text()).toBe(200);
      await page.goto(`/admin/collections/${slug}/${id}/`);
      const locked = page.getByRole("dialog", { name: "Eddie Editor is editing this article." });
      await expect(locked).toBeVisible();
      await expectAccessible(page);
      const box = (await locked.boundingBox())!;
      expect(box.x).toBeGreaterThanOrEqual(0);
      expect(box.x + box.width).toBeLessThanOrEqual(320);
      await noSidewaysScroll(page);
      await everyControlReachable(page, "dialog[open]");
    } finally {
      await editor.dispose();
      const left = await admin.get(`/api/admin/collections/${slug}`);
      if (left.ok()) {
        const { schemaVersion } = (await left.json()) as { schemaVersion: number };
        await admin.delete(`/api/admin/collections/${slug}?schemaVersion=${schemaVersion}&confirm=true`);
      }
    }
  });

  test("a list with rows picked, its bulk bar showing", async ({ page, admin }) => {
    const title = uniqueTitle("Reflow");
    await made(admin, "articles", { title });
    await signIn(page, "admin");
    await page.goto("/admin/collections/articles/");
    await page.getByRole("checkbox", { name: `Select ${title}`, exact: true }).check();
    await expect(page.getByRole("region", { name: "Bulk actions" }).getByText("1 selected")).toBeVisible();
    await noSidewaysScroll(page);
  });

  test("an open dialog fits the window", async ({ page }) => {
    await signIn(page, "admin");
    await page.goto("/admin/collections/library/");
    await page.getByRole("button", { name: "Add from URL" }).click();
    const dialog = page.getByRole("dialog", { name: "Add from URL" });
    await expect(dialog).toBeVisible();
    const box = (await dialog.boundingBox())!;
    expect(box.x).toBeGreaterThanOrEqual(0);
    expect(box.x + box.width).toBeLessThanOrEqual(320);
    await noSidewaysScroll(page);
  });

  test("sign-in", async ({ page }) => {
    await page.goto("/admin/sign-in/");
    await expect(page.getByRole("button", { name: "Sign in" })).toBeVisible();
    await noSidewaysScroll(page);
  });

  test("setup, both steps", async ({ page }) => {
    const own = await ownInstall();
    try {
      await page.goto(`${own.base}/admin/setup/`);
      await expect(page.getByRole("heading", { name: "Your account" })).toBeVisible();
      await noSidewaysScroll(page);
      await page.getByLabel("Name").fill("Ada");
      await page.getByLabel("Email").fill("ada@e2e.test");
      await page.getByLabel("Password", { exact: true }).fill("e2e-correct-horse-battery");
      await page.getByRole("button", { name: "Create account" }).click();
      await expect(page.getByRole("heading", { name: "Start with" })).toBeVisible();
      await noSidewaysScroll(page);
    } finally {
      await own.stop();
    }
  });

  test("the builder, every row and dialog, every control reachable", async ({ page, admin }) => {
    test.setTimeout(240_000);
    const slug = `reflow_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
    const res = await admin.post("/api/admin/collections", { data: { slug, labels: { singular: "Note", plural: "Notes" }, admin: { hidden: true }, fields: everyKind(slug) } });
    expect(res.status(), await res.text()).toBe(201);
    await signIn(page, "admin");
    await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
    await expect(page.getByRole("heading", { level: 1, name: "Notes › Edit fields" })).toBeVisible();
    await noSidewaysScroll(page);
    await everyControlReachable(page, "main");

    // A row of every kind open, one at a time.
    const rows = page.getByRole("list", { name: "Fields in Notes" }).locator(":scope > li > .toggle");
    for (let i = 0; i < everyKind(slug).length; i++) {
      await rows.nth(i).press("Enter");
      await expect(rows.nth(i)).toHaveAttribute("aria-expanded", "true");
      await noSidewaysScroll(page);
    }
    // The last open, each of its controls in reach; then a list one, with the most in it.
    await everyControlReachable(page, "main");
    await page.getByRole("button", { name: /^Size, / }).press("Enter");
    await everyControlReachable(page, "main");

    const more = page.getByRole("button", { name: "More: Size" });
    await more.press("Enter");
    await noSidewaysScroll(page);
    await page.getByRole("button", { name: "Move to…" }).press("Enter");
    await expect(page.getByRole("dialog", { name: "Move to…" })).toBeVisible();
    await noSidewaysScroll(page);
    await everyControlReachable(page, "dialog[open]");
    await page.getByRole("dialog", { name: "Move to…" }).getByRole("button", { name: "Cancel" }).press("Enter");

    await page.getByRole("button", { name: "Add field", exact: true }).press("Enter");
    const add = page.getByRole("dialog", { name: "Add a field to Notes" });
    await expect(add).toBeVisible();
    await noSidewaysScroll(page);
    await everyControlReachable(page, "dialog[open]");
    await add.getByRole("radio", { name: "Dropdown" }).check();
    await add.getByRole("textbox", { name: "Label", exact: true }).fill("Colour");
    await add.getByRole("textbox", { name: "Label Row 1" }).fill("Red");
    await noSidewaysScroll(page);
    await everyControlReachable(page, "dialog[open]");
    await add.getByRole("button", { name: "Add field" }).press("Enter");
    await expect(add).toBeHidden();

    await page.getByRole("button", { name: "Review and save" }).press("Enter");
    const review = page.getByRole("dialog", { name: "Review changes to Notes" });
    await expect(review.getByRole("heading", { level: 3 }).first()).toBeVisible();
    await noSidewaysScroll(page);
    await everyControlReachable(page, "dialog[open]");
    await review.getByRole("button", { name: "Back to editing" }).press("Enter");

    await page.goto(`/admin/content-types/edit/${slug}/?tab=settings`);
    await expect(page.getByRole("region", { name: "Settings" }).getByRole("heading", { name: "Names", level: 2 })).toBeVisible();
    await noSidewaysScroll(page);
    await everyControlReachable(page, "main");
    await page.getByRole("group", { name: "Danger zone" }).getByRole("button", { name: "Delete Notes…" }).press("Enter");
    await expect(page.getByRole("dialog", { name: "Delete Notes?" })).toBeVisible();
    await expectAccessible(page);
    await noSidewaysScroll(page);
    await everyControlReachable(page, "dialog[open]");
  });

  // On an install of its own: the shared server's list holds every type the suite has made by
  // then, and tabbing through hundreds of rows outlasts the test on Firefox.
  test("the content types list and its template dialog", async ({ page }) => {
    test.setTimeout(90_000);
    const own = await ownInstall();
    try {
      await page.goto(`${own.base}/admin/`);
      await createAccount(page);
      await page.getByRole("radio", { name: /^Blog/ }).check();
      await page.getByRole("button", { name: "Finish setup" }).click();
      await expect(page.locator("p.done")).toBeVisible();
      await page.goto(`${own.base}/admin/content-types/`);
      await reachableTypes(page);
    } finally {
      await own.stop();
    }
  });

  async function reachableTypes(page: import("@playwright/test").Page) {
    await expect(page.getByRole("table")).toBeVisible();
    await noSidewaysScroll(page);
    await page.getByRole("button", { name: "Add new" }).press("Enter");
    await noSidewaysScroll(page);
    await everyControlReachable(page, "main");
    await page.keyboard.press("Escape");
    await page.getByRole("button", { name: "Start from a template" }).press("Enter");
    await expect(page.getByRole("dialog", { name: "Start from a template" })).toBeVisible();
    await noSidewaysScroll(page);
    await everyControlReachable(page, "dialog[open]");
  }

  test("the new content type form", async ({ page }) => {
    await signIn(page, "admin");
    await page.goto("/admin/content-types/new/?kind=collection");
    await expect(page.getByRole("heading", { name: "Add new", level: 1 })).toBeVisible();
    // The heading comes first; the form waits on its own code and the list of types.
    await expect(page.getByRole("textbox", { name: "Plural name" })).toBeVisible();
    await noSidewaysScroll(page);
    await everyControlReachable(page, "main");
  });
});

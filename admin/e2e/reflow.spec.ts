import type { APIRequestContext } from "@playwright/test";
import { expect, ownInstall, signIn, test, uniqueTitle } from "./fixtures.ts";
import { png } from "./media.ts";

// Reflow (WCAG 1.4.10): at 320 CSS px wide no screen scrolls sideways. A list's table may
// scroll inside its own region (tables are exempt); the page itself may not.
test.use({ viewport: { width: 320, height: 640 } });

async function noSidewaysScroll(page: import("@playwright/test").Page) {
  const { scroll, inner } = await page.evaluate(() => ({ scroll: document.documentElement.scrollWidth, inner: window.innerWidth }));
  expect(scroll, `the page is ${scroll} px wide in a ${inner} px window`).toBeLessThanOrEqual(inner);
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
});

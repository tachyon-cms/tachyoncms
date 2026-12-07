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

// Each screen, as an Admin, by what it needs made first.
const screens: [string, (admin: APIRequestContext) => Promise<string>][] = [
  ["the dashboard", async () => "/admin/"],
  ["a list with status tabs", async () => "/admin/collections/articles/"],
  ["the media library", async () => "/admin/collections/library/"],
  ["a new document", async () => "/admin/collections/articles/new/"],
  ["a global", async () => "/admin/globals/settings/"],
  ["a screen that isn't there", async () => "/admin/collections/no-such-thing/"],
  ["an edit screen with every simple field", async (a) => `/admin/collections/kinds/${await made(a, "kinds", { text: uniqueTitle("Reflow") })}/`],
  ["an edit screen with rows, tabs and groups", async (a) => `/admin/collections/layouts/${await made(a, "layouts", { title: uniqueTitle("Reflow"), needed: "x" })}/`],
  ["an edit screen with arrays and blocks", async (a) => `/admin/collections/menus/${await made(a, "menus", { title: uniqueTitle("Reflow") })}/`],
  ["an edit screen with rich text", async (a) => `/admin/collections/stories/${await made(a, "stories", { title: uniqueTitle("Reflow") })}/`],
  ["an edit screen with relationships", async (a) => `/admin/collections/reviews/${await made(a, "reviews", { title: uniqueTitle("Reflow") })}/`],
  [
    "a file's edit screen",
    async (a) => {
      const res = await a.post("/api/library", { multipart: { file: png("reflow.png") } });
      expect(res.status(), await res.text()).toBe(201);
      return `/admin/collections/library/${((await res.json()) as { id: string }).id}/`;
    },
  ],
];

test.describe("320 px reflow", { tag: "@cross" }, () => {
  for (const [name, url] of screens)
    test(name, async ({ page, admin }) => {
      const to = await url(admin);
      await signIn(page, "admin");
      await page.goto(to);
      await expect(page.getByRole("heading", { level: 1 })).toBeVisible();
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

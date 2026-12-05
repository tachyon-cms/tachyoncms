import type { APIRequestContext, Page } from "@playwright/test";
import { expect, expectAccessible, signIn, test } from "./fixtures.ts";

/** A collection of its own, hidden from the sidebar so the shell's tests don't see it, with
 * these documents in it (each published unless it's a draft). Returns its list's address. */
async function notes(admin: APIRequestContext, docs: { title: string; draft?: boolean }[], schema: Record<string, unknown> = {}) {
  const slug = `notes_${Date.now().toString(36)}${Math.random().toString(36).slice(2, 7)}`;
  const res = await admin.post("/api/admin/collections", {
    data: {
      slug,
      labels: { singular: "Note", plural: "Notes" },
      admin: { hidden: true },
      fields: [{ name: "title", type: "text", required: true }],
      ...schema,
    },
  });
  expect(res.status(), await res.text()).toBe(201);
  for (const doc of docs) {
    const made = await admin.post(`/api/${slug}`, { data: { title: doc.title } });
    expect(made.status(), await made.text()).toBe(201);
    const { id } = (await made.json()) as { id: string };
    if (schema.versions && !doc.draft) expect((await admin.post(`/api/${slug}/${id}/publish`)).status()).toBe(200);
  }
  return `/admin/collections/${slug}/`;
}

const titles = (page: Page) => page.locator("tbody .name");
const tab = (page: Page, name: RegExp) => page.getByRole("navigation", { name: "Filter by status" }).getByRole("link", { name });
const header = (page: Page, name: string) => page.getByRole("columnheader", { name });

test.describe("the list", { tag: "@cross" }, () => {
  test("search, sort with aria-sort, paging, status tabs with counts (a zero tab still shown)", async ({ page, admin }) => {
    const list = await notes(
      admin,
      [{ title: "Banana" }, { title: "Cherry", draft: true }, { title: "100% Date" }, { title: "Apple" }],
      { versions: { drafts: true }, admin: { hidden: true, pagination: { defaultLimit: 2, limits: [2, 5] } } },
    );
    await signIn(page, "editor");
    await page.goto(list);

    await expect(tab(page, /^All \(4\)$/)).toHaveAttribute("aria-current", "page");
    await expect(tab(page, /^Published \(3\)$/)).toBeVisible();
    await expect(tab(page, /^Drafts \(1\)$/)).toBeVisible();
    await expect(tab(page, /^Scheduled \(0\)$/)).toBeVisible();

    // Newest first by default, two a page.
    await expect(header(page, "Updated")).toHaveAttribute("aria-sort", "descending");
    await expect(titles(page)).toHaveText(["Apple", "100% Date"]);
    await expect(page.locator(".pager").getByText("4 items")).toBeVisible();
    await expectAccessible(page);

    // By keyboard, and focus stays on the header after the list reloads.
    await header(page, "Title").getByRole("link").focus();
    await page.keyboard.press("Enter");
    await expect(page).toHaveURL(/[?&]sort=title\b/);
    await expect(header(page, "Title").getByRole("link")).toBeFocused();
    await expect(page.getByRole("status").filter({ hasText: "4 items" })).toBeAttached();
    await expect(header(page, "Title")).toHaveAttribute("aria-sort", "ascending");
    await expect(header(page, "Updated")).not.toHaveAttribute("aria-sort");
    await expect(titles(page)).toHaveText(["100% Date", "Apple"]);
    await header(page, "Title").getByRole("link").click();
    await expect(header(page, "Title")).toHaveAttribute("aria-sort", "descending");
    await expect(titles(page)).toHaveText(["Cherry", "Banana"]);

    // By keyboard onto the last page: Next goes, and focus lands on the heading, not the page.
    await page.getByRole("link", { name: "Next page" }).focus();
    await page.keyboard.press("Enter");
    await expect(page).toHaveURL(/[?&]page=2\b/);
    await expect(page.getByRole("heading", { name: "Notes", level: 1 })).toBeFocused();
    await expect(titles(page)).toHaveText(["Apple", "100% Date"]);
    await expect(page.getByRole("link", { name: "Next page" })).toHaveCount(0);
    await page.goBack();
    await expect(titles(page)).toHaveText(["Cherry", "Banana"]);

    await page.getByLabel("Show").selectOption("5");
    await expect(titles(page)).toHaveText(["Cherry", "Banana", "Apple", "100% Date"]);

    // `%` is matched as itself, not as "anything".
    await page.getByRole("searchbox", { name: "Search notes" }).fill("%");
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await expect(page).toHaveURL(/[?&]search=%25/);
    await expect(titles(page)).toHaveText(["100% Date"]);
    // The tabs count the collection, not the search.
    await expect(tab(page, /^All \(4\)$/)).toBeVisible();

    await tab(page, /^Drafts/).click();
    await expect(tab(page, /^Drafts/)).toHaveAttribute("aria-current", "page");
    await expect(page.getByText("No notes match.")).toBeVisible();
    await page.getByRole("searchbox").fill("");
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await expect(titles(page)).toHaveText(["Cherry"]);
    await expect(page.getByRole("row").filter({ hasText: "Cherry" })).toContainText("Draft");
    await tab(page, /^Scheduled/).click();
    await expect(page.getByText("No notes match.")).toBeVisible();
  });

  test("a collection without drafts has no tabs and no Status column", async ({ page, admin }) => {
    const list = await notes(admin, [{ title: "Plain" }]);
    await signIn(page, "editor");
    await page.goto(list);
    await expect(titles(page)).toHaveText(["Plain"]);
    await expect(page.getByRole("navigation", { name: "Filter by status" })).toHaveCount(0);
    await expect(page.getByRole("columnheader")).toHaveText([/^Title/, /^Updated/]);

    // An address the collection can't take falls back to the defaults instead of breaking.
    await page.goto(`${list}?where=${encodeURIComponent('{"and":5}')}&limit=500&sort=nope&status=draft`);
    await expect(titles(page)).toHaveText(["Plain"]);
    await expect(page.getByLabel("Show")).toHaveValue("10");
    await expect(header(page, "Updated")).toHaveAttribute("aria-sort", "descending");
  });

  test("empty and no-match states show their text and actions", async ({ page, admin }) => {
    const empty = await notes(admin, []);
    await signIn(page, "editor");
    await page.goto(empty);
    await expect(page.getByText("No notes yet.")).toBeVisible();
    await expect(page.getByRole("link", { name: "Add new" })).toHaveCount(2);
    await expectAccessible(page);
    // A tab where there are no drafts isn't a filter.
    await page.goto(`${empty}?status=draft`);
    await expect(page.getByText("No notes yet.")).toBeVisible();

    const one = await notes(admin, [{ title: "Only" }]);
    await page.goto(`${one}?search=nothing-like-it`);
    await expect(page.getByText("No notes match.")).toBeVisible();
    await expect(page.getByRole("searchbox")).toHaveValue("nothing-like-it");
    await page.getByRole("link", { name: "Clear search and filters" }).click();
    await expect(titles(page)).toHaveText(["Only"]);
    await expect(page.getByRole("searchbox")).toHaveValue("");
    await expect(page).not.toHaveURL(/search=/);
  });

  // Step 20 adds the row checkboxes, and with them the Viewer's "no checkboxes" check.
  test("Viewer: no Add new, no Trash", async ({ page, admin, newContext }) => {
    const list = await notes(admin, [{ title: "Read me" }, { title: "Keep me" }]);
    await signIn(page, "viewer");
    await page.goto(list);
    await expect(titles(page)).toHaveText(["Keep me", "Read me"]);
    await expect(page.getByRole("link", { name: "Add new" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: /^Trash/ })).toHaveCount(0);
    await expect(page.getByRole("link", { name: "Edit" }).first()).toBeVisible();
    await expectAccessible(page);

    // An Editor has Trash, with Undo.
    const editor = await (await newContext()).newPage();
    await signIn(editor, "editor");
    await editor.goto(list);
    await editor.getByRole("button", { name: "Trash Read me" }).click();
    await expect(editor.getByText("Moved “Read me” to the Trash.")).toBeVisible();
    await expect(titles(editor)).toHaveText(["Keep me"]);
    await editor.getByRole("button", { name: "Undo" }).click();
    await expect(editor.getByText("“Read me” is back from the Trash.")).toBeVisible();
    // Restoring counts as a change, so it's the newest again.
    await expect(titles(editor)).toHaveText(["Read me", "Keep me"]);
  });

  test("markup-like and unbroken titles render as text", async ({ page, admin }) => {
    // Each browser's run makes its own pair on the shared server, hence first().
    const markup = "<img src=x onerror=alert(1)>";
    const long = "a".repeat(300);
    for (const title of [markup, long]) {
      const res = await admin.post("/api/articles", { data: { title } });
      expect(res.status(), await res.text()).toBe(201);
    }
    page.on("dialog", (d) => {
      throw new Error(`a dialog opened: ${d.message()}`);
    });
    await page.setViewportSize({ width: 320, height: 800 });
    await signIn(page, "editor");
    await expect(page.getByRole("region", { name: "Recently edited" }).getByRole("link", { name: markup, exact: true }).first()).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);

    await page.goto("/admin/collections/articles/?search=onerror");
    await expect(page.getByRole("link", { name: markup, exact: true }).first()).toBeVisible();
    await expect(page.locator("img[src=x]")).toHaveCount(0);
    await page.goto(`/admin/collections/articles/?search=${long}`);
    await expect(page.getByRole("link", { name: long, exact: true }).first()).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await expectAccessible(page);
  });
});

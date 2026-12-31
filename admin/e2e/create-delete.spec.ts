import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import type { APIRequestContext, Locator, Page } from "@playwright/test";
import { expect, expectAccessible, signIn, test } from "./fixtures.ts";
import { stored } from "./media.ts";

// Creating and deleting content types in the admin (D15, D16), against the real server. Each test picks slugs of
// its own, so browser projects and repeats running at once don't meet.

const id = () => `${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
const sidebar = (page: Page) => page.getByRole("navigation", { name: "Main" });
const row = (page: Page, label: string) => page.getByRole("button", { name: new RegExp(`^${label.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}, `) });
const dialog = (page: Page) => page.getByRole("dialog", { name: /^Review changes to / });
async function said(box: Locator) {
  const lines = box.locator("li > div");
  return Promise.all(Array.from({ length: await lines.count() }, async (_, i) => ((await lines.nth(i).textContent()) ?? "").trim()));
}
async function review(page: Page) {
  await page.getByRole("button", { name: "Review and save" }).click();
  await expect(dialog(page).getByRole("heading", { level: 3 }).first()).toBeVisible();
  await expectAccessible(page);
  return dialog(page);
}
/** Adds a field through the type picker; `more` fills the type's short form. */
async function add(page: Page, type: string, label: string, more?: (d: Locator) => Promise<void>) {
  await page.getByRole("button", { name: "Add field", exact: true }).click();
  const d = page.getByRole("dialog", { name: /^Add a field to / });
  await d.getByRole("radio", { name: type, exact: true }).check();
  await d.getByRole("textbox", { name: "Label", exact: true }).fill(label);
  await more?.(d);
  await d.getByRole("button", { name: "Add field" }).click();
  await expect(d).toBeHidden();
}
/** The names form: each name, then the slug typed over the derived one. */
async function names(page: Page, kind: string, fill: Record<string, string>, slug: string) {
  await page.goto(`/admin/content-types/new/?kind=${kind}`);
  await expect(page.getByRole("heading", { name: "Add new", level: 1 })).toBeVisible();
  for (const [label, value] of Object.entries(fill)) await page.getByRole("textbox", { name: label, exact: true }).fill(value);
  await page.getByRole("textbox", { name: "Slug" }).fill(slug);
  await page.getByRole("button", { name: "Create and add fields" }).click();
}
/** Removes what a test made, last made first, so nothing it made is left in others' sidebars. */
async function drop(admin: APIRequestContext, slugs: string[]) {
  for (const slug of slugs.reverse()) {
    const res = await admin.get(`/api/admin/collections/${slug}`);
    if (!res.ok()) continue;
    const { schemaVersion } = (await res.json()) as { schemaVersion: number };
    const gone = await admin.delete(`/api/admin/collections/${slug}?schemaVersion=${schemaVersion}&confirm=true`);
    expect(gone.ok(), await gone.text()).toBe(true);
  }
}

test.describe("creating content types", () => {
  test("someone who has only used WordPress builds Products", async ({ page, admin }) => {
    const slug = `products_${id()}`;
    try {
      await signIn(page, "admin");
      await page.goto("/admin/content-types/new/?kind=collection");
      // The seeded Products already has `products`: the derived slug says so as it's typed.
      await page.getByRole("textbox", { name: "Plural name" }).fill("Products");
      await page.getByRole("textbox", { name: "Singular name" }).fill("Product");
      await expect(page.getByRole("textbox", { name: "Slug" })).toHaveValue("products");
      await expect(page.getByText("There's already a content type called products.")).toBeVisible();
      await expect(page.getByRole("button", { name: "Create and add fields" })).toBeDisabled();
      await expectAccessible(page);
      await page.getByRole("textbox", { name: "Slug" }).fill(slug);
      await page.getByRole("button", { name: "Create and add fields" }).click();

      await expect(page.getByRole("heading", { level: 1, name: "Products › Edit fields" })).toBeFocused();
      await expect(page).toHaveURL(/\/admin\/content-types\/new\/\?kind=collection$/);
      await expect(row(page, "Title")).toBeVisible();
      await add(page, "Number", "Price");
      await add(page, "Image or file", "Photo", (d) => d.getByRole("checkbox", { name: "Library", exact: true }).check());
      await add(page, "Dropdown", "Category", async (d) => {
        await d.getByRole("textbox", { name: "Label Row 1" }).fill("Tools");
        await d.getByRole("button", { name: "Add row" }).click();
        await d.getByRole("textbox", { name: "Label Row 2" }).fill("Toys");
      });
      let box = await review(page);
      expect(await said(box)).toEqual(["Creates Products with 4 fields."]);
      await box.getByRole("button", { name: "Create Products" }).click();
      await expect(page).toHaveURL(new RegExp(`/admin/content-types/edit/${slug}/$`));
      await expect(page.getByRole("heading", { level: 1, name: "Products › Edit fields" })).toBeVisible();

      // The sidebar has it, and a product is added from there.
      const link = sidebar(page).locator(`a[href="/admin/collections/${slug}/"]`);
      await expect(link).toHaveText("Products");
      await link.click();
      await page.getByRole("link", { name: "Add new" }).first().click();
      await page.getByRole("textbox", { name: "Title (required)" }).fill("Hammer");
      await page.getByRole("textbox", { name: "Price", exact: true }).fill("12");
      await page.getByRole("combobox", { name: "Category" }).selectOption({ label: "Tools" });
      await page.getByRole("button", { name: "Create", exact: true }).click();
      await page.waitForURL((u) => new RegExp(`/admin/collections/${slug}/[^/]+/$`).test(u.pathname) && !u.pathname.endsWith("/new/"));
      const docId = page.url().split("/").at(-2)!;

      // Price (USD), its API name changed too: the value moves with it (R21).
      await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
      await row(page, "Price").click();
      await page.getByRole("textbox", { name: "Label", exact: true }).fill("Price (USD)");
      await page.getByRole("button", { name: "Change" }).click();
      const apiName = page.getByRole("textbox", { name: "Name in the API" });
      await apiName.fill("priceUsd");
      await apiName.press("Tab");
      box = await review(page);
      expect(await said(box)).toEqual(["Price is renamed to Price (USD). What's in it moves with it."]);
      await box.getByRole("button", { name: "Save changes" }).click();
      await expect(page.getByRole("main").getByText("Saved. Products now has 4 fields.")).toBeVisible();
      let stored = (await (await admin.get(`/api/${slug}/${docId}?depth=0`)).json()) as Record<string, unknown>;
      expect(stored).toMatchObject({ priceUsd: 12 });
      expect(stored).not.toHaveProperty("price");

      // Category goes, the review counting the product that has one.
      await page.getByRole("button", { name: "More: Category" }).click();
      await page.getByRole("button", { name: "Delete" }).click();
      box = await review(page);
      expect(await said(box)).toEqual(["Category is removed. 1 of 1 products has one; it's deleted from it."]);
      await box.getByRole("button", { name: "Delete Category from 1 product and save" }).click();
      await expect(page.getByRole("main").getByText("Saved. Products now has 3 fields.")).toBeVisible();
      await page.goto(`/admin/collections/${slug}/${docId}/`);
      await expect(page.getByRole("textbox", { name: "Price (USD)" })).toHaveValue("12");
      await expect(page.getByRole("combobox", { name: "Category" })).toHaveCount(0);
      stored = (await (await admin.get(`/api/${slug}/${docId}?depth=0`)).json()) as Record<string, unknown>;
      expect(stored).not.toHaveProperty("category");
    } finally {
      await drop(admin, [slug]);
    }
  });

  test("a lost answer to a create is checked against the server", async ({ page, admin }) => {
    const slug = `lost_${id()}`;
    try {
      await signIn(page, "admin");
      await names(page, "collection", { "Plural name": "Notes", "Singular name": "Note" }, slug);
      await add(page, "Number", "Count");
      // The server makes it; the answer never arrives.
      await page.route("**/api/admin/collections", async (route) => {
        if (route.request().method() !== "POST") return route.fallback();
        await route.fetch();
        await route.abort("failed");
      });
      const box = await review(page);
      await box.getByRole("button", { name: "Create Notes" }).click();
      await expect(page).toHaveURL(new RegExp(`/admin/content-types/edit/${slug}/$`));
      await expect(page.getByRole("button", { name: "No changes" })).toBeVisible();
    } finally {
      await drop(admin, [slug]);
    }
  });

  test("a global and a shared block are created; the block is used in a blocks field", async ({ page, admin }) => {
    const [global, block, pages] = [`site_${id()}`, `cta_${id()}`, `pages_${id()}`];
    try {
      await signIn(page, "admin");
      // A global: one name, the slug from it, no Title.
      await page.goto("/admin/content-types/new/?kind=global");
      await page.getByRole("textbox", { name: "Name", exact: true }).fill("Site settings");
      await expect(page.getByRole("textbox", { name: "Slug" })).toHaveValue("site_settings");
      await expectAccessible(page);
      await names(page, "global", { Name: "Site settings" }, global);
      await expect(page.getByRole("heading", { level: 1, name: "Site settings › Edit fields" })).toBeVisible();
      await expect(page.getByRole("list", { name: "Fields in Site settings" }).getByRole("listitem")).toHaveCount(0);
      await add(page, "Text", "Tagline");
      let box = await review(page);
      expect(await said(box)).toEqual(["Creates Site settings with 1 field."]);
      await box.getByRole("button", { name: "Create Site settings" }).click();
      await expect(page).toHaveURL(new RegExp(`/admin/content-types/edit/${global}/$`));
      await expect(sidebar(page).locator(`a[href="/admin/globals/${global}/"]`)).toHaveText("Site settings");
      expect((await (await admin.get(`/api/admin/collections/${global}`)).json()).schema).toMatchObject({ kind: "global", fields: [{ name: "tagline" }] });

      // A shared block: names and slug, no Title, not in the sidebar.
      await names(page, "block", { "Plural name": "Calls to action", "Singular name": "Call to action" }, block);
      await expect(page.getByRole("heading", { level: 1, name: "Call to action › Edit fields" })).toBeVisible();
      await add(page, "Text", "Heading");
      box = await review(page);
      expect(await said(box)).toEqual(["Creates Calls to action with 1 field."]);
      await box.getByRole("button", { name: "Create Call to action" }).click();
      await expect(page).toHaveURL(new RegExp(`/admin/content-types/edit/${block}/$`));
      expect((await (await admin.get(`/api/admin/collections/${block}`)).json()).schema).toMatchObject({ kind: "block", fields: [{ name: "heading" }] });

      // Used in a blocks field of a new collection.
      await names(page, "collection", { "Plural name": "Landing pages", "Singular name": "Landing page" }, pages);
      await page.getByRole("button", { name: "Add field", exact: true }).click();
      const d = page.getByRole("dialog", { name: /^Add a field to / });
      await d.getByRole("radio", { name: "Flexible content (blocks)", exact: true }).check();
      await d.getByRole("textbox", { name: "Label", exact: true }).fill("Layout");
      await d.getByRole("radio", { name: "Use a shared block" }).check();
      await d.getByRole("combobox", { name: "Shared block" }).selectOption(block);
      await d.getByRole("button", { name: "Add field" }).click();
      box = await review(page);
      expect(await said(box)).toEqual(["Creates Landing pages with 2 fields."]);
      await box.getByRole("button", { name: "Create Landing pages" }).click();
      await expect(page).toHaveURL(new RegExp(`/admin/content-types/edit/${pages}/$`));
      const made = await admin.post(`/api/${pages}`, { data: { title: "Home", layout: [{ blockType: block, heading: "Hello" }] } });
      expect(made.status(), await made.text()).toBe(201);
    } finally {
      await drop(admin, [global, block, pages]);
    }
  });
});

/** Makes `schema` through the API. */
async function make(admin: APIRequestContext, schema: Record<string, unknown>) {
  const res = await admin.post("/api/admin/collections", { data: schema });
  expect(res.status(), await res.text()).toBe(201);
}
/** The objects the default storage holds for `slug`, at any depth. */
const objects = (slug: string): string[] => {
  try {
    return readdirSync(join(process.env.TACHYON_E2E_UPLOADS!, slug), { recursive: true, withFileTypes: true })
      .filter((e) => e.isFile())
      .map((e) => e.name);
  } catch {
    return [];
  }
};
const settings = (page: Page, slug: string) => page.goto(`/admin/content-types/edit/${slug}/?tab=settings`);

test.describe("deleting content types", () => {
  test("deleting a block in use is refused with links", async ({ page, admin }) => {
    const [block, pages] = [`cta_${id()}`, `pages_${id()}`];
    try {
      await make(admin, { slug: block, kind: "block", labels: { singular: "Call to action", plural: "Calls to action" }, fields: [{ name: "heading", type: "text" }] });
      await make(admin, {
        slug: pages,
        labels: { singular: "Landing page", plural: "Landing pages" },
        admin: { hidden: true },
        fields: [{ name: "layout", type: "blocks", label: "Layout", blocks: [{ blockRef: block }] }],
      });
      await signIn(page, "admin");
      await settings(page, block);
      const zone = page.getByRole("group", { name: "Danger zone" });
      await expect(zone.getByText("Used in Landing pages › Layout. Remove it there first.")).toBeVisible();
      await expect(zone.getByRole("link", { name: "Landing pages › Layout" })).toHaveAttribute("href", `/admin/content-types/edit/${pages}/?tab=fields`);
      await expect(zone.getByRole("button", { name: "Delete this block" })).toHaveCount(0);
      await expectAccessible(page);

      // Once nothing uses it, it goes after a confirm.
      await drop(admin, [pages]);
      await settings(page, block);
      await zone.getByRole("button", { name: "Delete this block" }).click();
      const d = page.getByRole("dialog", { name: "Delete Call to action?" });
      await expectAccessible(page);
      await d.getByRole("button", { name: "Delete Call to action" }).click();
      await expect(page).toHaveURL(/\/admin\/content-types\/$/);
      await expect(page.getByRole("main").getByText("Deleted Call to action.")).toBeVisible();
      expect((await admin.get(`/api/admin/collections/${block}`)).status()).toBe(404);
    } finally {
      await drop(admin, [block, pages]);
    }
  });

  test("a collection with documents and files is deleted after typing its name", { tag: "@cross" }, async ({ page, admin }) => {
    const slug = `goods_${id()}`;
    try {
      await make(admin, {
        slug,
        labels: { singular: "Product", plural: "Products" },
        versions: { drafts: true },
        upload: { mimeTypes: ["image/*"] },
        fields: [{ name: "title", type: "text" }],
      });
      const made = [];
      for (const name of ["a.png", "b.png", "c.png"]) made.push(await stored(admin, slug, name, { title: name }));
      const edit = await admin.patch(`/api/${slug}/${made[0].id}`, { data: { title: "A again" } });
      expect(edit.ok(), await edit.text()).toBe(true);
      const trashed = await admin.delete(`/api/${slug}/${made[2].id}`);
      expect(trashed.ok(), await trashed.text()).toBe(true);
      expect(objects(slug).length).toBeGreaterThan(0);

      await signIn(page, "admin");
      await expect(sidebar(page).locator(`a[href="/admin/collections/${slug}/"]`)).toHaveText("Products");
      await settings(page, slug);
      await page.getByRole("group", { name: "Danger zone" }).getByRole("button", { name: "Delete Products…" }).click();
      const d = page.getByRole("dialog", { name: "Delete Products?" });
      await expect(d.getByText(/^3 products \(1 in the Trash\), with \d+ old versions$/)).toBeVisible();
      await expect(d.getByText("3 files they hold")).toBeVisible();
      await expect(d.getByText(`Products disappears from the sidebar and the API (/api/${slug})`)).toBeVisible();
      await expect(d.getByRole("button", { name: "Download the 2 live products as JSON" })).toBeVisible();
      await expectAccessible(page);

      const download = page.waitForEvent("download");
      await d.getByRole("button", { name: "Download the 2 live products as JSON" }).click();
      const file = await (await download).path();
      expect((JSON.parse(readFileSync(file, "utf8")) as unknown[]).length).toBe(2);

      const box = d.getByRole("textbox", { name: 'Type "Products" to confirm' });
      await box.fill("Product");
      await d.getByRole("button", { name: "Delete Products and everything in it" }).click();
      await expect(d.getByText('Type "Products" exactly to delete it.')).toBeVisible();
      await expect(box).toBeFocused();
      expect((await admin.get(`/api/admin/collections/${slug}`)).status()).toBe(200);
      await box.fill("Products");
      await d.getByRole("button", { name: "Delete Products and everything in it" }).click();

      await expect(page).toHaveURL(/\/admin\/content-types\/$/);
      await expect(page.getByRole("main").getByText("Deleted Products.")).toBeVisible();
      await expect(sidebar(page).locator(`a[href="/admin/collections/${slug}/"]`)).toHaveCount(0);
      expect((await admin.get(`/api/admin/collections/${slug}`)).status()).toBe(404);
      await expect.poll(() => objects(slug), { timeout: 30_000 }).toEqual([]);
    } finally {
      await drop(admin, [slug]);
    }
  });

  test("a collection another links to can't be deleted", async ({ page, admin }) => {
    const [target, posts] = [`goods_${id()}`, `posts_${id()}`];
    try {
      await make(admin, { slug: target, labels: { singular: "Product", plural: "Products" }, admin: { hidden: true }, fields: [{ name: "title", type: "text" }] });
      await make(admin, {
        slug: posts,
        labels: { singular: "Post", plural: "Posts" },
        admin: { hidden: true },
        fields: [{ name: "product", type: "relationship", relationTo: target, label: "Product" }],
      });
      await signIn(page, "admin");
      await settings(page, target);
      await page.getByRole("group", { name: "Danger zone" }).getByRole("button", { name: "Delete Products…" }).click();
      const d = page.getByRole("dialog", { name: "Delete Products?" });
      await expect(d.getByText("Posts › Product links here. Change it first.")).toBeVisible();
      await expect(d.getByRole("link", { name: "Posts › Product" })).toHaveAttribute("href", `/admin/content-types/edit/${posts}/?tab=fields`);
      await expect(d.getByRole("button", { name: /^Delete Products/ })).toHaveCount(0);
      await expect(d.getByRole("textbox")).toHaveCount(0);
      await expectAccessible(page);
      await d.getByRole("button", { name: "Cancel" }).click();
      await expect(d).toBeHidden();
      await expect(page.getByRole("button", { name: "Delete Products…" })).toBeFocused();
      expect((await admin.get(`/api/admin/collections/${target}`)).status()).toBe(200);
    } finally {
      await drop(admin, [target, posts]);
    }
  });
});

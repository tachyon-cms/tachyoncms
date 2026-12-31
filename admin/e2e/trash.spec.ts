import type { APIRequestContext, Locator, Page } from "@playwright/test";
import { USERS, apiAs, expect, expectAccessible, shiftTab, signIn, signOut, tab, test, uniqueTitle } from "./fixtures.ts";

// Each test has collections of its own: other specs trash articles, so a shared collection's
// Trash count would change under these.

/** The collections this test made, removed after it so runs don't pile them up. */
let made: string[] = [];

/** A hidden collection of its own, called Notes unless `schema` says otherwise. Returns its slug. */
async function collection(admin: APIRequestContext, schema: Record<string, unknown> = {}) {
  const slug = `trash_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
  made.push(slug);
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
  return slug;
}

/** A document by whoever `api` is, sent again while the server answers that the fields just
 * changed (other workers adding collections). Returns its ID. */
async function make(api: APIRequestContext, slug: string, data: Record<string, unknown>) {
  let res = await api.post(`/api/${slug}`, { data });
  for (let i = 0; res.status() === 409 && i < 100 && (await res.text()).includes("fields just changed"); i++) {
    await new Promise((r) => setTimeout(r, 50));
    res = await api.post(`/api/${slug}`, { data });
  }
  expect(res.status(), await res.text()).toBe(201);
  return ((await res.json()) as { id: string }).id;
}

async function trash(api: APIRequestContext, slug: string, id: string) {
  const res = await api.delete(`/api/${slug}/${id}`);
  expect(res.status(), await res.text()).toBe(204);
}

const trashLink = (page: Page, n: number) => page.getByRole("link", { name: `Trash (${n})`, exact: true });
const names = (page: Page) => page.locator("tbody .name");
const rowBox = (page: Page, title: string) => page.getByRole("checkbox", { name: `Select ${title}`, exact: true });
const bar = (page: Page) => page.getByRole("region", { name: "Bulk actions" });

/** Tab (or Shift+Tab, when `target` comes earlier) until `target` has focus: keyboard only. */
async function tabTo(page: Page, target: Locator) {
  await expect(target).toHaveCount(1);
  const back = await target.evaluate((el) => {
    const from = document.activeElement;
    return !!from && from !== document.body && !!(from.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_PRECEDING);
  });
  for (let i = 0; i < 100 && !(await target.evaluate((el) => el === document.activeElement)); i++) await (back ? shiftTab(page) : tab(page));
  await expect(target).toBeFocused();
}

/** Posts that link to writers, and a post trashed before its writer: its restore is refused for
 * the missing link. Without drafts unless asked: with them, each error names its copy, and
 * until fix/trash-missing-link-code merges the server's `missing-link` code needs every message
 * to be the bare one. Returns the posts' slug and the post's title. */
async function orphan(admin: APIRequestContext, drafts = false) {
  const authors = await collection(admin, {
    labels: { singular: "Writer", plural: "Writers" },
    admin: { hidden: true, useAsTitle: "name" },
    fields: [{ name: "name", type: "text", required: true }],
  });
  const posts = await collection(admin, {
    labels: { singular: "Post", plural: "Posts" },
    ...(drafts && { versions: { drafts: true } }),
    fields: [
      { name: "title", type: "text", required: true },
      { name: "writer", type: "relationship", relationTo: authors, label: "Writer" },
    ],
  });
  const writer = await make(admin, authors, { name: "Wren" });
  const title = uniqueTitle("Orphan");
  const post = await make(admin, posts, { title, writer });
  if (drafts) {
    const res = await admin.post(`/api/${posts}/${post}/publish`);
    expect(res.status(), await res.text()).toBe(200);
  }
  // The post first: a live link keeps the writer out of the Trash.
  await trash(admin, posts, post);
  await trash(admin, authors, writer);
  return { posts, title };
}

test.describe("the Trash", () => {
  test.afterEach(async ({ admin }) => {
    // Last made first: posts link to writers.
    for (const slug of made.reverse()) {
      const res = await admin.get(`/api/admin/collections/${slug}`);
      if (!res.ok()) continue;
      const { schemaVersion } = (await res.json()) as { schemaVersion: number };
      const gone = await admin.delete(`/api/admin/collections/${slug}?schemaVersion=${schemaVersion}&confirm=true`);
      expect(gone.ok(), await gone.text()).toBe(true);
    }
    made = [];
  });

  test("trash, find it in Trash, restore, it's back", { tag: "@cross" }, async ({ page, admin }) => {
    const slug = await collection(admin, {
      labels: { singular: "Article", plural: "Articles" },
      versions: { drafts: { autosave: { interval: 2000 } } },
    });
    const title = uniqueTitle("Lost");
    const id = await make(admin, slug, { title });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/${id}/`);
    await page.getByRole("button", { name: "Move to Trash" }).click();
    await expect(page.getByRole("main").getByText(`Moved “${title}” to the Trash.`)).toBeVisible();

    await trashLink(page, 1).click();
    await expect(names(page)).toHaveText([title]);
    await expect(page.getByRole("columnheader", { name: "Deleted" })).toBeVisible();
    await expect(page.getByRole("columnheader", { name: "Status" })).toHaveCount(0);
    await page.getByRole("button", { name: `Restore ${title}`, exact: true }).click();
    await expect(page.getByRole("main").getByText(`“${title}” is back.`, { exact: true })).toBeVisible();
    await expect(names(page)).toHaveCount(0);
    await expect(page.getByText("The Trash is empty.")).toBeVisible();
    await expect(trashLink(page, 0)).toBeVisible();

    await page.getByRole("link", { name: "Edit it" }).click();
    await expect(page).toHaveURL(new RegExp(`/admin/collections/${slug}/${id}/$`));
    await expect(page.getByLabel("Title")).toHaveValue(title);
  });

  test("a restore refused for a missing link explains it", async ({ page, admin }) => {
    const { posts, title } = await orphan(admin);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${posts}/?status=trash`);
    await rowBox(page, title).check();
    await bar(page).getByRole("button", { name: "Restore", exact: true }).click();
    await expect(bar(page).getByRole("status")).toContainText(`1 couldn't be brought back: ${title}`);

    const why = bar(page).getByRole("button", { name: `See why ${title}`, exact: true });
    await why.click();
    const dialog = page.getByRole("dialog", { name: title, exact: true });
    await expect(dialog.getByText("A document it links to has been deleted. Restore that first, or remove the link after restoring.")).toBeVisible();
    // The field by its label, then the server's own words.
    await expect(dialog.locator("li .field")).toHaveText(["Writer"]);
    await expect(dialog.locator("li .message")).toHaveText(["doesn't match any document in the related collection"]);
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(why).toBeFocused();
    // Still in the Trash: nothing came back.
    await expect(names(page)).toHaveText([title]);

    // Open read only (P24): the post as it went, with the link that stops it.
    await why.click();
    await dialog.getByRole("button", { name: "Open read only" }).click();
    await expect(page).toHaveURL(new RegExp(`/admin/collections/${posts}/trash/[^/]+/$`));
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(title);
  });

  test("open a trashed post read only, then restore it", async ({ page, admin }) => {
    const slug = await collection(admin, {
      fields: [
        { name: "title", type: "text", required: true },
        { name: "body", type: "textarea", label: "Body" },
        { name: "pinned", type: "checkbox", label: "Pinned", admin: { position: "sidebar" } },
      ],
    });
    const title = uniqueTitle("Kept");
    const id = await make(admin, slug, { title, body: "Ten percent off.", pinned: true });
    await trash(admin, slug, id);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/?status=trash`);
    await page.getByRole("link", { name: title, exact: true }).click();
    await expect(page).toHaveURL(`/admin/collections/${slug}/trash/${id}/`);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(title);
    await expect(page.getByText("Deleted just now.", { exact: true })).toBeVisible();
    await expect(page.getByRole("status").filter({ hasText: "This is in the Trash. Restore it to edit." })).toBeVisible();
    await expect(page.getByLabel("Title")).toHaveValue(title);
    await expect(page.getByLabel("Body")).toHaveValue("Ten percent off.");
    // Every field as it was, none of them open to change.
    for (const field of [page.getByLabel("Title"), page.getByLabel("Body")]) await expect(field).not.toBeEditable();
    await expect(page.getByLabel("Pinned")).toBeChecked();
    await page.getByLabel("Pinned").click({ force: true });
    await expect(page.getByLabel("Pinned")).toBeChecked();
    await expect(page.getByRole("button", { name: /^(Save|Publish)/ })).toHaveCount(0);

    await page.getByRole("button", { name: `Restore ${title}`, exact: true }).click();
    await expect(page).toHaveURL(`/admin/collections/${slug}/${id}/`);
    await expect(page.getByRole("status").filter({ hasText: `“${title}” is back.` })).toBeVisible();
    await expect(page.getByLabel("Title")).toBeEditable();
    // Said once: a reload doesn't say it again.
    await page.reload();
    await expect(page.getByLabel("Title")).toHaveValue(title);
    await expect(page.getByRole("main").getByText(`“${title}” is back.`, { exact: true })).toHaveCount(0);
    expect((await admin.get(`/api/${slug}/trash/${id}`)).status()).toBe(404);
  });

  test("the trashed view passes axe", async ({ page, admin }) => {
    const slug = await collection(admin);
    const title = uniqueTitle("Gone");
    const id = await make(admin, slug, { title });
    await trash(admin, slug, id);
    const live = await make(admin, slug, { title: uniqueTitle("Live") });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/trash/${id}/`);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(title);
    await expectAccessible(page);

    // Delete permanently confirms, then goes back to the Trash.
    await page.getByRole("button", { name: `Delete permanently ${title}`, exact: true }).click();
    const single = page.getByRole("dialog", { name: "Permanently delete 1 document? This can't be undone." });
    await expect(single).toContainText(title);
    await expectAccessible(page);
    await single.getByRole("button", { name: "Delete permanently" }).click();
    await expect(page).toHaveURL(`/admin/collections/${slug}/?status=trash`);
    await expect(page.getByText("The Trash is empty.")).toBeVisible();

    // A live document isn't in the Trash: said, with the way back.
    await page.goto(`/admin/collections/${slug}/trash/${live}/`);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("That document isn't in the Trash.");
    await expectAccessible(page);
    await page.getByRole("main").getByRole("link", { name: "Trash", exact: true }).last().click();
    await expect(page).toHaveURL(`/admin/collections/${slug}/?status=trash`);
  });

  // Enable once fix/trash-missing-link-code merges: today a drafts restore's errors carry the
  // copy prefixes, so the server leaves out `code: "missing-link"` and the line doesn't show.
  test.fixme("a drafts document's restore refused for a missing link explains it too", async ({ page, admin }) => {
    const { posts, title } = await orphan(admin, true);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${posts}/?status=trash`);
    await rowBox(page, title).check();
    await bar(page).getByRole("button", { name: "Restore", exact: true }).click();
    await bar(page).getByRole("button", { name: `See why ${title}`, exact: true }).click();
    const dialog = page.getByRole("dialog", { name: title, exact: true });
    // Both copies link to the writer: the prefixes became tags [R2], one row each.
    await expect(dialog.locator("li .field")).toHaveText(["Writer", "Writer"]);
    await expect(dialog.locator("li .tag")).toHaveText(["Draft", "Published"]);
    await expect(dialog.getByText("A document it links to has been deleted. Restore that first, or remove the link after restoring.")).toBeVisible();
    await expectAccessible(page);
  });

  test("delete permanently and Empty Trash", async ({ page, admin }) => {
    const slug = await collection(admin);
    const titles = ["One", "Two", "Three", "Four", "Five"];
    for (const t of titles) await trash(admin, slug, await make(admin, slug, { title: t }));
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    // Without drafts, the Trash link shows only while there's something in it.
    await expect(trashLink(page, 5)).toBeVisible();
    await page.goto(`/admin/collections/${slug}/?status=trash`);
    await expect(names(page)).toHaveCount(5);

    // One row's: Escape is Cancel, then the action.
    await page.getByRole("button", { name: "Delete permanently One", exact: true }).click();
    const single = page.getByRole("dialog", { name: "Permanently delete 1 document? This can't be undone." });
    await expect(single).toContainText("One");
    await page.keyboard.press("Escape");
    await expect(single).toHaveCount(0);
    await expect(names(page)).toHaveCount(5);
    await page.getByRole("button", { name: "Delete permanently One", exact: true }).click();
    await single.getByRole("button", { name: "Delete permanently" }).click();
    await expect(page.getByRole("main").getByText("Deleted 1 note.", { exact: true })).toBeVisible();
    await expect(trashLink(page, 4)).toBeVisible();
    await expect(names(page)).not.toContainText(["One"]);

    // Two at once from the bulk bar.
    await rowBox(page, "Two").check();
    await rowBox(page, "Three").check();
    await bar(page).getByRole("button", { name: "Delete permanently" }).click();
    const several = page.getByRole("dialog", { name: "Permanently delete 2 documents? This can't be undone." });
    await expect(several).toBeVisible();
    await expectAccessible(page);
    await several.getByRole("button", { name: "Delete permanently" }).click();
    await expect(bar(page).getByRole("status")).toHaveText("Deleted 2 notes.");
    await expect(trashLink(page, 2)).toBeVisible();

    // The rest with Empty Trash, which names the count.
    await page.getByRole("button", { name: "Empty Trash" }).click();
    const empty = page.getByRole("dialog", { name: "Permanently delete all 2 documents in the Trash? This can't be undone." });
    // D12: the question takes focus, and the first control after it is the safe one.
    await expect(empty.getByRole("heading")).toBeFocused();
    await tab(page);
    await expect(empty.getByRole("button", { name: "Cancel" })).toBeFocused();
    await empty.getByRole("button", { name: "Empty Trash" }).click();
    await expect(page.getByRole("main").getByText("Deleted 2.", { exact: true })).toBeVisible();
    await expect(page.getByText("The Trash is empty.")).toBeVisible();
    await expect(trashLink(page, 0)).toBeVisible();
    await expect(page.getByRole("button", { name: "Empty Trash" })).toHaveCount(0);
    const left = (await (await admin.get(`/api/${slug}/trash`)).json()) as { docs: unknown[] };
    expect(left.docs).toHaveLength(0);

    // Out of the Trash, an empty one isn't offered.
    await page.getByRole("link", { name: "All (0)" }).click();
    await expect(page.getByText("No notes yet.", { exact: true })).toBeVisible();
    await expect(page.getByRole("link", { name: /^Trash/ })).toHaveCount(0);
  });

  test("an Author's Empty Trash empties only their own", async ({ page, admin }) => {
    const slug = await collection(admin);
    const author = await apiAs(USERS.author.email);
    await trash(admin, slug, await make(admin, slug, { title: "Theirs" }));
    for (const t of ["Mine A", "Mine B"]) await trash(author, slug, await make(author, slug, { title: t }));
    await author.dispose();

    await signIn(page, "author");
    await page.goto(`/admin/collections/${slug}/?status=trash`);
    await expect(trashLink(page, 2)).toBeVisible();
    await expect(names(page)).toHaveCount(2);
    await expect(names(page)).not.toContainText(["Theirs"]);
    await page.getByRole("button", { name: "Empty Trash" }).click();
    await page
      .getByRole("dialog", { name: "Permanently delete all 2 documents in the Trash? This can't be undone." })
      .getByRole("button", { name: "Empty Trash" })
      .click();
    await expect(page.getByRole("main").getByText("Deleted 2.", { exact: true })).toBeVisible();
    await expect(page.getByText("The Trash is empty.")).toBeVisible();

    // The Admin still finds the other person's.
    await signOut(page);
    // The app sends itself to sign-in after signing out; a goto that starts first is aborted.
    await expect(page).toHaveURL(/\/admin\/sign-in\//);
    await signIn(page, "admin");
    await page.goto(`/admin/collections/${slug}/?status=trash`);
    await expect(names(page)).toHaveText(["Theirs"]);
    await expect(trashLink(page, 1)).toBeVisible();
  });

  test("restore and Empty Trash by keyboard alone (D12)", async ({ page, admin }) => {
    const slug = await collection(admin);
    for (const title of ["Kept", "Gone"]) await trash(admin, slug, await make(admin, slug, { title }));
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/?status=trash`);
    await expect(names(page)).toHaveCount(2);

    await tabTo(page, page.getByRole("button", { name: "Restore Kept", exact: true }));
    await page.keyboard.press("Enter");
    await expect(page.getByRole("main").getByText("“Kept” is back.", { exact: true })).toBeVisible();
    await expect(names(page)).toHaveText(["Gone"]);

    await tabTo(page, page.getByRole("button", { name: "Empty Trash" }));
    await page.keyboard.press("Enter");
    const empty = page.getByRole("dialog", { name: "Permanently delete the 1 document in the Trash? This can't be undone." });
    await expect(empty.getByRole("heading")).toBeFocused();
    await expectAccessible(page);
    await tab(page);
    await expect(empty.getByRole("button", { name: "Cancel" })).toBeFocused();
    await tab(page);
    await expect(empty.getByRole("button", { name: "Empty Trash" })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("main").getByText("Deleted 1.", { exact: true })).toBeVisible();
    await expect(page.getByText("The Trash is empty.")).toBeVisible();
  });

  test("the Trash and its dialogs pass axe", async ({ page, admin }) => {
    const { posts, title } = await orphan(admin);
    const other = uniqueTitle("Other");
    await trash(admin, posts, await make(admin, posts, { title: other }));
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${posts}/?status=trash`);
    await expect(names(page)).toHaveCount(2);
    await expectAccessible(page);

    await page.getByRole("button", { name: `Delete permanently ${other}`, exact: true }).click();
    const single = page.getByRole("dialog", { name: "Permanently delete 1 document? This can't be undone." });
    await expect(single).toBeVisible();
    await expectAccessible(page);
    await single.getByRole("button", { name: "Cancel" }).click();

    await page.getByRole("button", { name: "Empty Trash" }).click();
    const empty = page.getByRole("dialog", { name: "Permanently delete all 2 documents in the Trash? This can't be undone." });
    await expect(empty).toBeVisible();
    await expectAccessible(page);
    await empty.getByRole("button", { name: "Cancel" }).click();

    await rowBox(page, title).check();
    await bar(page).getByRole("button", { name: "Restore", exact: true }).click();
    await bar(page).getByRole("button", { name: `See why ${title}`, exact: true }).click();
    const why = page.getByRole("dialog", { name: title, exact: true });
    await expect(why.getByText(/A document it links to has been deleted/)).toBeVisible();
    await expectAccessible(page);
  });
});

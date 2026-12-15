import type { APIRequestContext, Page } from "@playwright/test";
import { USERS, apiAs, expect, expectAccessible, signIn, test } from "./fixtures.ts";
import { pics, png } from "./media.ts";

/** `api.post`, sent again while the server answers that the fields just changed: other
 * workers adding collections change the folders' schema under this test. */
async function post(api: APIRequestContext, url: string, data: Record<string, unknown>) {
  for (let i = 0; ; i++) {
    const res = await api.post(url, { data });
    if (res.status() !== 409 || i === 100 || !(await res.text()).includes("fields just changed")) return res;
    await new Promise((r) => setTimeout(r, 50));
  }
}

/** A collection of its own, out of the sidebar. Returns its slug. */
async function notes(admin: APIRequestContext, schema: Record<string, unknown> = {}) {
  const slug = `bulk_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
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

/** A note by whoever `api` is; with `publish`, published too. */
async function note(api: APIRequestContext, slug: string, title: string, publish = false) {
  const made = await post(api, `/api/${slug}`, { title });
  expect(made.status(), await made.text()).toBe(201);
  const { id } = (await made.json()) as { id: string };
  if (publish) {
    const res = await api.post(`/api/${slug}/${id}/publish`);
    if (res.status() !== 200) throw new Error(await res.text());
  }
  return id;
}

const drafts = { versions: { drafts: true } };
const rowBox = (page: Page, title: string) => page.getByRole("checkbox", { name: `Select ${title}`, exact: true });
const pageBox = (page: Page) => page.getByRole("checkbox", { name: "Select all on this page" });
const bar = (page: Page) => page.getByRole("region", { name: "Bulk actions" });
const summary = (page: Page) => bar(page).getByRole("status");

test.describe("bulk actions", () => {
  test("bulk trash with undo", { tag: "@cross" }, async ({ page, admin }) => {
    const slug = await notes(admin);
    const author = await apiAs(USERS.author.email);
    await note(admin, slug, "Spring sale");
    await note(author, slug, "Mine one");
    await note(author, slug, "Mine two");
    await signIn(page, "author");
    await page.goto(`/admin/collections/${slug}/`);

    // Someone else's note isn't the Author's to change, so it can't be picked.
    await expect(page.getByRole("link", { name: "Spring sale", exact: true })).toBeVisible();
    await expect(rowBox(page, "Spring sale")).toHaveCount(0);
    await rowBox(page, "Mine one").check();
    await expect(pageBox(page)).toHaveJSProperty("indeterminate", true);
    await expect(bar(page).getByText("1 selected")).toBeVisible();
    await pageBox(page).check();
    await expect(pageBox(page)).toHaveJSProperty("indeterminate", false);
    await expect(bar(page).getByText("2 selected")).toBeVisible();
    // Every match would take in the note left out, so there's no offer to select them all.
    await expect(bar(page).getByRole("button", { name: /^Select all \d/ })).toHaveCount(0);
    await expectAccessible(page);

    await bar(page).getByRole("button", { name: "Move to Trash" }).click();
    await expect(summary(page)).toHaveText("Moved 2 notes to the Trash.");
    await expect(page.locator("tbody .name")).toHaveText(["Spring sale"]);
    // Focus lands on Undo, so the keyboard has it at once.
    const undo = page.getByRole("button", { name: "Undo" });
    await expect(undo).toBeFocused();
    await expectAccessible(page);
    await page.keyboard.press("Enter");
    await expect(summary(page)).toHaveText("2 notes are back from the Trash.");
    await expect(page.locator("tbody .name")).toHaveCount(3);
    const trash = (await (await admin.get(`/api/${slug}/trash`)).json()) as { docs: unknown[] };
    expect(trash.docs).toHaveLength(0);
    await author.dispose();
  });

  test("bulk publish with one failure lists it", { tag: "@cross" }, async ({ page, admin }) => {
    // The rule refuses one draft, so the batch is refused and each is published singly. The
    // server hides a document a rule keeps from someone, so its reason is "not found".
    const slug = await notes(admin, { ...drafts, access: { publish: { title: { not_equals: "Embargoed" } } } });
    for (const t of ["Embargoed", "Draft A", "Draft B"]) await note(admin, slug, t);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await pageBox(page).check();
    await bar(page).getByRole("button", { name: "Publish", exact: true }).click();
    await expect(summary(page)).toHaveText(
      "Published 2 notes. 1 couldn't be published: Embargoed (not found).",
    );
    await expect(page.getByRole("link", { name: /^Published \(2\)$/ })).toBeVisible();
    await expectAccessible(page);

    await rowBox(page, "Draft A").check();
    await bar(page).getByRole("button", { name: "Unpublish" }).click();
    await expect(summary(page)).toHaveText("Unpublished 1 note.");
    await expect(page.getByRole("link", { name: /^Published \(1\)$/ })).toBeVisible();
  });

  test("select all matching uses the search, and the selection clears when the list changes", async ({ page, admin }) => {
    const slug = await notes(admin, { admin: { hidden: true, pagination: { defaultLimit: 2, limits: [2, 5] } } });
    for (const t of ["Keep me", "Pear 1", "Pear 2", "Pear 3"]) await note(admin, slug, t);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/?search=Pear`);
    await pageBox(page).check();
    await expect(bar(page).getByText("All 2 items on this page are selected.")).toBeVisible();
    await bar(page).getByRole("button", { name: "Select all 3 items" }).click();
    await expect(bar(page).getByText("All 3 items are selected.")).toBeVisible();

    // Another search drops it.
    await page.getByLabel("Search notes").fill("Keep");
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await expect(page.locator("tbody .name")).toHaveText(["Keep me"]);
    await expect(bar(page).getByText("Nothing selected")).toBeVisible();
    await expect(rowBox(page, "Keep me")).not.toBeChecked();

    await page.goto(`/admin/collections/${slug}/?search=Pear`);
    await pageBox(page).check();
    await bar(page).getByRole("button", { name: "Select all 3 items" }).click();
    await bar(page).getByRole("button", { name: "Move to Trash" }).click();
    await expect(summary(page)).toHaveText("Moved 3 notes to the Trash.");
    const left = (await (await admin.get(`/api/${slug}?depth=0`)).json()) as { docs: { title: string }[] };
    expect(left.docs.map((d) => d.title)).toEqual(["Keep me"]);

    // A filter change drops a page selection too.
    await page.goto(`/admin/collections/${slug}/`);
    await rowBox(page, "Keep me").check();
    await page.goto(`/admin/collections/${slug}/?where=${encodeURIComponent(JSON.stringify({ title: { equals: "Keep me" } }))}`);
    await expect(rowBox(page, "Keep me")).not.toBeChecked();
    await expect(bar(page).getByText("Nothing selected")).toBeVisible();
  });

  test("a row picked while the next page loads isn't kept", async ({ page, admin }) => {
    const slug = await notes(admin, { admin: { hidden: true, pagination: { defaultLimit: 2, limits: [2, 5] } } });
    for (const t of ["One", "Two", "Three"]) await note(admin, slug, t);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await expect(page.locator("tbody .name")).toHaveText(["Three", "Two"]);
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    await page.route(`**/api/${slug}?*page=2*`, async (route) => {
      await held;
      await route.continue();
    });
    await page.getByRole("link", { name: "Next page" }).click();
    // The old page still shows while the next one loads; a pick there must not stick. It's
    // aria-disabled meanwhile, which Playwright would wait out, so the click is forced.
    await expect(rowBox(page, "Two")).toHaveAttribute("aria-disabled", "true");
    await rowBox(page, "Two").click({ force: true });
    await expect(rowBox(page, "Two")).not.toBeChecked();
    release();
    await expect(page.locator("tbody .name")).toHaveText(["One"]);
    await expect(bar(page).getByText("Nothing selected")).toBeVisible();
    await expect(rowBox(page, "One")).not.toBeChecked();
  });

  test("a tile ticked while the library re-reads for its sizes stays ticked", async ({ page, admin }) => {
    const slug = await pics(admin);
    const res = await admin.post(`/api/${slug}`, { multipart: { file: png("slow.png") } });
    expect(res.status(), await res.text()).toBe(201);
    // Every read says the sizes aren't made yet, so the library keeps re-reading the same
    // list; once the tile shows, the next read is held until the tick is in.
    let reads = 0;
    let hold = false;
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    await page.route(new RegExp(`/api/${slug}\\?`), async (route) => {
      if (route.request().method() !== "GET" || !route.request().url().includes("depth=1&")) return route.continue();
      reads++;
      if (hold) await held;
      const answer = await route.fetch();
      const body = (await answer.json()) as { docs: Record<string, unknown>[] };
      for (const d of body.docs) Object.assign(d, { sizes: { thumbnail: null }, thumbnailURL: null });
      await route.fulfill({ response: answer, json: body });
    });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await expect(page.getByText("Processing sizes…")).toBeVisible();
    const seen = reads;
    hold = true;
    await expect.poll(() => reads, { timeout: 10_000 }).toBe(seen + 1);
    // The same list is being read: the box stays live.
    await expect(rowBox(page, "slow.png")).not.toHaveAttribute("aria-disabled", "true");
    await rowBox(page, "slow.png").check();
    hold = false;
    release();
    await expect.poll(() => reads, { timeout: 10_000 }).toBeGreaterThan(seen + 1);
    await expect(rowBox(page, "slow.png")).toBeChecked();
    await expect(bar(page).getByText("1 selected")).toBeVisible();
  });

  test("a Viewer gets no checkboxes and no bulk actions", async ({ page, admin }) => {
    const slug = await notes(admin, drafts);
    await note(admin, slug, "Look only", true);
    await signIn(page, "viewer");
    await page.goto(`/admin/collections/${slug}/`);
    await expect(page.locator("tbody .name")).toHaveText(["Look only"]);
    await expect(page.getByRole("checkbox")).toHaveCount(0);
    await expect(bar(page)).toHaveCount(0);
  });

  test("an Author gets Move to Trash only: they may not publish", async ({ page, admin }) => {
    const slug = await notes(admin, drafts);
    const author = await apiAs(USERS.author.email);
    await note(author, slug, "Plain");
    await author.dispose();
    await signIn(page, "author");
    await page.goto(`/admin/collections/${slug}/`);
    await expect(bar(page).getByRole("button", { name: "Move to Trash" })).toBeVisible();
    await expect(bar(page).getByRole("button", { name: /Publish|Unpublish|Move to folder/ })).toHaveCount(0);
  });

  test("Move to folder in the library", { tag: "@cross" }, async ({ page, admin }) => {
    const slug = await pics(admin, {}, { folders: true });
    for (const name of ["kiwi.png", "lime.png", "stay.png"]) {
      const res = await admin.post(`/api/${slug}`, { multipart: { file: png(name) } });
      expect(res.status(), await res.text()).toBe(201);
    }
    const box = await post(admin, "/api/folders", { name: "Fruit box", collections: [slug] });
    expect(box.status(), await box.text()).toBe(201);
    const { id: folder } = (await box.json()) as { id: string };

    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await rowBox(page, "kiwi.png").check();
    await rowBox(page, "lime.png").check();
    await bar(page).getByRole("button", { name: "Move to folder" }).click();
    const dialog = page.getByRole("dialog", { name: "Move 2 pictures to a folder" });
    await dialog.getByRole("combobox", { name: "Folder" }).fill("Fruit");
    await dialog.getByRole("option", { name: "Fruit box" }).click();
    await expectAccessible(page);
    await dialog.getByRole("button", { name: "Move", exact: true }).click();
    await expect(summary(page)).toHaveText("Moved 2 pictures to Fruit box.");
    const all = (await (await admin.get(`/api/${slug}?depth=0&limit=10`)).json()) as { docs: { filename: string; folder: string | null }[] };
    const where = Object.fromEntries(all.docs.map((d) => [d.filename, d.folder ?? null]));
    expect(where).toEqual({ "kiwi.png": folder, "lime.png": folder, "stay.png": null });
    await expect(page.getByRole("list", { name: "Pictures" }).getByRole("link", { name: /kiwi\.png/ })).toHaveCount(0);
  });
});

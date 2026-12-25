import type { APIRequestContext, Locator, Page } from "@playwright/test";
import { USERS, apiAs, expect, expectAccessible, newUser, shiftTab, signIn, signOut, tab, test, uniqueTitle } from "./fixtures.ts";

// Each test has collections of its own: a shared collection's versions would grow under other
// specs' saves, and its revision counts with them.

/** The collections and globals this test made, removed after it so runs don't pile them up. */
let made: string[] = [];

type Node = { type: string; content?: Node[]; text?: string };
const doc = (text: string): Node => ({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text }] }] });

/** A hidden collection of its own keeping drafts without autosave, called Articles, with a
 * title and a rich text body unless `schema` says otherwise. Returns its slug. */
async function collection(admin: APIRequestContext, schema: Record<string, unknown> = {}) {
  const slug = `hist_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
  made.push(slug);
  const res = await admin.post("/api/admin/collections", {
    data: {
      slug,
      labels: { singular: "Article", plural: "Articles" },
      admin: { hidden: true },
      versions: { drafts: true },
      fields: [
        { name: "title", type: "text", required: true },
        { name: "body", type: "richText", label: "Body" },
      ],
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

async function publish(api: APIRequestContext, path: string) {
  const res = await api.post(`${path}/publish`);
  expect(res.status(), await res.text()).toBe(200);
}

const titleOf = async (api: APIRequestContext, path: string) => ((await (await api.get(path)).json()) as { title: string }).title;

const box = (page: Page) => page.getByRole("group", { name: "Publish", exact: true });
const browse = (page: Page) => page.getByRole("link", { name: "Browse revisions" });
const radios = (page: Page) => page.getByRole("radiogroup", { name: "Versions" }).getByRole("radio");
const diff = (page: Page) => page.getByRole("table", { name: /^Changes from / });
/** The diff's row for the field labelled `label`. */
const row = (page: Page, label: string) => diff(page).getByRole("row").filter({ has: page.getByRole("rowheader", { name: label, exact: true }) });
const confirm = (page: Page) => page.getByRole("dialog", { name: "Restore this version?" });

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

test.describe("History", () => {
  test.afterEach(async ({ admin }) => {
    for (const slug of made.reverse()) {
      const res = await admin.get(`/api/admin/collections/${slug}`);
      if (!res.ok()) continue;
      const { schemaVersion } = (await res.json()) as { schemaVersion: number };
      const gone = await admin.delete(`/api/admin/collections/${slug}?schemaVersion=${schemaVersion}&confirm=true`);
      expect(gone.ok(), await gone.text()).toBe(true);
    }
    made = [];
  });

  test("change a title and a rich text word, compare, restore to draft", { tag: "@cross" }, async ({ page, admin }) => {
    const slug = await collection(admin);
    const before = uniqueTitle("Spring sale");
    const after = `${before} 2027`;
    const id = await make(admin, slug, { title: before, body: doc("Save 40% on everything.") });
    const path = `/api/${slug}/${id}`;
    await publish(admin, path);

    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/${id}/`);
    await expect(box(page).getByText("Revisions: 2")).toBeVisible();
    await page.getByLabel("Title").fill(after);
    const body = page.getByRole("textbox", { name: "Body", exact: true });
    await body.click();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.type("Save 35% on everything.");
    await box(page).getByRole("button", { name: "Save draft", exact: true }).click();
    await expect(box(page).getByText("Revisions: 3")).toBeVisible();
    // The edit goes live, so a restore into the draft has a published copy to leave alone.
    await publish(admin, path);

    await browse(page).click();
    await expect(page).toHaveURL(new RegExp(`/admin/collections/${slug}/${id}/history/$`));
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(`History of “${after}”`);
    await expect(page.getByText("4 revisions", { exact: true })).toBeVisible();
    // Newest first, under the two fixed rows.
    await expect(radios(page)).toHaveCount(6);
    await expect(radios(page).nth(0)).toHaveAccessibleName("Current draft");
    await expect(radios(page).nth(1)).toHaveAccessibleName("Published (live)");

    // The editor's save, against the published copy before it.
    await page.getByRole("radio", { name: /^Draft · You · / }).check();
    await expect(row(page, "Title").locator("del")).toHaveText(`removed: ${before}`);
    await expect(row(page, "Title").locator("ins")).toHaveText(`added: ${after}`);
    await expect(row(page, "Body").locator("del")).toHaveText("removed: 40%");
    await expect(row(page, "Body").locator("ins")).toHaveText("added: 35%");
    await expect(row(page, "Body")).toContainText("Save");

    // The first publish, by the Admin: nothing changed from the draft before it.
    await page.getByRole("radio", { name: /^Published · Ada Admin · / }).last().check();
    await expect(page.getByText("No differences", { exact: true }).first()).toBeVisible();
    await page.getByRole("button", { name: "Restore this version" }).click();
    await expect(confirm(page)).toContainText(/This copies the version from .+ into the draft\. Nothing changes on the site until you publish\./);
    await confirm(page).getByRole("button", { name: "Restore to draft" }).click();

    await expect(page).toHaveURL(`/admin/collections/${slug}/${id}/`);
    await expect(page.getByRole("status").filter({ hasText: /Restored the version from .+\. It's in the draft; publish when you're ready\./ })).toBeVisible();
    await expect(page.getByLabel("Title")).toHaveValue(before);
    expect(await titleOf(admin, `${path}?draft=true`)).toBe(before);
    expect(await titleOf(admin, path)).toBe(after);
    // The restore is a save of its own.
    await expect(box(page).getByText("Revisions: 5")).toBeVisible();
  });

  test("a version by a deleted user says who, marked deleted", async ({ page, admin }) => {
    const slug = await collection(admin);
    const gone = await newUser(admin, "editor");
    const theirs = await apiAs(gone.email);
    const title = uniqueTitle("Left");
    const id = await make(theirs, slug, { title });
    await theirs.dispose();
    const res = await admin.delete(`/api/users/${gone.id}`);
    expect(res.ok(), await res.text()).toBe(true);

    await signIn(page, "admin");
    await page.goto(`/admin/collections/${slug}/${id}/history/`);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(`History of “${title}”`);
    await expect(page.getByRole("radio", { name: new RegExp(`^Draft · ${gone.name} \\(deleted\\) · `) })).toHaveCount(1);
  });

  test("a scheduled publish and a trash restore show as ordinary drafts", async ({ page, admin }) => {
    const slug = await collection(admin);
    const title = uniqueTitle("Later");
    const id = await make(admin, slug, { title });
    const path = `/api/${slug}/${id}`;
    const saved = await admin.patch(path, { data: { title: `${title} soon` } });
    expect(saved.status(), await saved.text()).toBe(200);
    // A schedule holds the draft as a version of its own (B13).
    const scheduled = await admin.put(`${path}/schedule`, { data: { publishAt: "2030-01-01T00:00:00Z" } });
    expect(scheduled.status(), await scheduled.text()).toBe(200);
    // A trash restore records one only when validation rewrote a copy, which no request can
    // set up (the server's restore_is_a_write covers it); the round trip must not mark any.
    const trashed = await admin.delete(path);
    expect(trashed.status(), await trashed.text()).toBe(204);
    const restored = await admin.post(`/api/${slug}/trash/${id}/restore`);
    expect(restored.status(), await restored.text()).toBe(200);

    await signIn(page, "admin");
    await page.goto(`/admin/collections/${slug}/${id}/history/`);
    await expect(page.getByText("3 revisions", { exact: true })).toBeVisible();
    // The create, the save and the schedule: three drafts, none marked otherwise.
    await expect(radios(page)).toHaveCount(4);
    await expect(radios(page).nth(0)).toHaveAccessibleName("Current draft");
    for (const n of [1, 2, 3]) await expect(radios(page).nth(n)).toHaveAccessibleName(/^Draft · You · /);
    // The schedule's against the save before it: the same draft.
    await expect(page.getByText("No differences", { exact: true }).first()).toBeVisible();
    await radios(page).nth(2).check();
    await expect(row(page, "Title").locator("ins")).toHaveText(`added: ${title} soon`);
  });

  test("an Author sees only their own post's history; a Viewer sees no Revisions line", async ({ page, admin }) => {
    const slug = await collection(admin);
    const author = await apiAs(USERS.author.email);
    const mine = uniqueTitle("Mine");
    const own = await make(author, slug, { title: mine });
    await author.dispose();
    const theirs = uniqueTitle("Theirs");
    const other = await make(admin, slug, { title: theirs });
    // Published, so the Author and the Viewer can open it at all.
    await publish(admin, `/api/${slug}/${other}`);

    await signIn(page, "author");
    await page.goto(`/admin/collections/${slug}/${own}/`);
    await browse(page).click();
    await expect(page).toHaveURL(new RegExp(`/admin/collections/${slug}/${own}/history/$`));
    await expect(page.getByRole("radio", { name: /^Draft · You · / })).toHaveCount(1);
    await expect(page.getByRole("button", { name: "Restore this version" })).toBeVisible();

    await page.goto(`/admin/collections/${slug}/${other}/`);
    await expect(page.getByLabel("Title")).toHaveValue(theirs);
    await expect(browse(page)).toHaveCount(0);
    await page.goto(`/admin/collections/${slug}/${other}/history/`);
    await expect(page.getByText("You can't see this document's history.", { exact: true })).toBeVisible();
    await expect(page.getByRole("link", { name: `Back to “${theirs}”` })).toBeVisible();
    await expect(radios(page)).toHaveCount(0);
    await expectAccessible(page);

    await signOut(page);
    await expect(page).toHaveURL(/\/admin\/sign-in\//);
    // The line follows readVersions, not update (D2): the Viewer's read-only box would show it.
    const viewer = await apiAs(USERS.viewer.email);
    const asked = await viewer.get(`/api/${slug}/${other}/access`);
    expect(asked.status()).toBe(200);
    expect(((await asked.json()) as { readVersions?: boolean }).readVersions).not.toBe(true);
    await viewer.dispose();
    await signIn(page, "viewer");
    await page.goto(`/admin/collections/${slug}/${other}/`);
    await expect(page.getByLabel("Title")).toHaveValue(theirs);
    await expect(page.getByText(/^You can view this .+ but not change it\.$/)).toBeVisible();
    await expect(page.getByText(/^Revisions/)).toHaveCount(0);
    await expect(browse(page)).toHaveCount(0);
  });

  test("the global history works the same", async ({ page, admin }) => {
    const slug = `histg_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
    made.push(slug);
    const res = await admin.post("/api/admin/collections", {
      data: { slug, kind: "global", labels: { singular: "Site", plural: "Site" }, versions: { drafts: true }, fields: [{ name: "tagline", type: "text", label: "Tagline" }] },
    });
    expect(res.status(), await res.text()).toBe(201);
    const path = `/api/globals/${slug}`;
    for (const tagline of ["Fresh bread daily", "Fresh bread hourly"]) {
      const saved = await admin.patch(`${path}`, { data: { tagline } });
      expect(saved.status(), await saved.text()).toBe(200);
    }

    await signIn(page, "editor");
    await page.goto(`/admin/globals/${slug}/`);
    await expect(box(page).getByText("Revisions: 2")).toBeVisible();
    await browse(page).click();
    await expect(page).toHaveURL(`/admin/globals/${slug}/history/`);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("History of “Site”");
    await expect(page.getByRole("link", { name: "Back to Site" })).toBeVisible();
    await expect(row(page, "Tagline").locator("del")).toHaveText("removed: Fresh bread daily");
    await expect(row(page, "Tagline").locator("ins")).toHaveText("added: Fresh bread hourly");
    await expectAccessible(page);

    // The first save, on its own: nothing came before it.
    await radios(page).last().check();
    await expect(page.getByRole("heading", { level: 3, name: "The first revision." })).toBeVisible();
    await expect(page.getByLabel("Tagline")).toHaveValue("Fresh bread daily");
    await page.getByRole("button", { name: "Restore this version" }).click();
    await expect(confirm(page)).toContainText(/This copies the version from .+ into the draft\./);
    await confirm(page).getByRole("button", { name: "Restore to draft" }).click();
    await expect(page).toHaveURL(`/admin/globals/${slug}/`);
    await expect(page.getByRole("status").filter({ hasText: /^Restored the version from / })).toBeVisible();
    await expect(page.getByLabel("Tagline")).toHaveValue("Fresh bread daily");
  });

  test("History and the restore confirm pass axe", async ({ page, admin }) => {
    const slug = await collection(admin);
    const title = uniqueTitle("Checked");
    const id = await make(admin, slug, { title, body: doc("One two three.") });
    const saved = await admin.patch(`/api/${slug}/${id}`, { data: { title: `${title} again`, body: doc("One two four.") } });
    expect(saved.status(), await saved.text()).toBe(200);

    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/${id}/history/`);
    await expect(row(page, "Body").locator("ins")).toHaveText("added: four.");
    await expectAccessible(page);

    // The oldest, shown alone and read only.
    await radios(page).last().check();
    await expect(page.getByRole("heading", { level: 3, name: "The first revision." })).toBeVisible();
    await expect(page.getByLabel("Title")).toHaveValue(title);
    await expectAccessible(page);

    await page.getByRole("button", { name: "Restore this version" }).click();
    await expect(confirm(page)).toBeVisible();
    await expectAccessible(page);
    await page.keyboard.press("Escape");
    await expect(confirm(page)).toHaveCount(0);
    expect(await titleOf(admin, `/api/${slug}/${id}?draft=true`)).toBe(`${title} again`);
  });

  test("compare and restore by keyboard alone (D12)", async ({ page, admin }) => {
    const slug = await collection(admin);
    const title = uniqueTitle("Keys");
    const id = await make(admin, slug, { title });
    for (const t of ["two", "three"]) {
      const saved = await admin.patch(`/api/${slug}/${id}`, { data: { title: `${title} ${t}` } });
      expect(saved.status(), await saved.text()).toBe(200);
    }

    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/${id}/history/`);
    // The newest is picked first, against the one before it.
    await expect(row(page, "Title").locator("ins")).toHaveText(`added: ${title} three`);
    const newest = radios(page).nth(1);
    await expect(newest).toBeChecked();
    await tabTo(page, newest);
    // An arrow moves to the next version down, and compares it with the one before.
    await page.keyboard.press("ArrowDown");
    await expect(radios(page).nth(2)).toBeChecked();
    await expect(radios(page).nth(2)).toBeFocused();
    await expect(row(page, "Title").locator("ins")).toHaveText(`added: ${title} two`);

    await tabTo(page, page.getByRole("button", { name: "Restore this version" }));
    await page.keyboard.press("Enter");
    // D12: the question takes focus, and the first control after it is the safe one.
    await expect(confirm(page).getByRole("heading")).toBeFocused();
    await tab(page);
    await expect(confirm(page).getByRole("button", { name: "Cancel" })).toBeFocused();
    await tab(page);
    await expect(confirm(page).getByRole("button", { name: "Restore to draft" })).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page).toHaveURL(`/admin/collections/${slug}/${id}/`);
    await expect(page.getByLabel("Title")).toHaveValue(`${title} two`);
    // Focus lands on the heading, where the banner is read from.
    await expect(page.getByRole("heading", { level: 1 })).toBeFocused();
  });
});

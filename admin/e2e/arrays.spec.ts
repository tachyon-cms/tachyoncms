import type { APIRequestContext, Locator, Page } from "@playwright/test";
import { expect, expectAccessible, signIn, test, uniqueTitle, withoutAutosave } from "./fixtures.ts";

// Menus (schema.json): links is an array of 1 to 3 rows, a link's Href shown only for an
// external one; sections are blocks, a shared Callout and an inline Hero. Drafts autosave
// 2 s after the last change.
const INTERVAL = 2000;
const box = (page: Page) => page.getByRole("group", { name: "Publish", exact: true });
const saveDraft = (page: Page) => box(page).getByRole("button", { name: "Save draft", exact: true });
const saved = (page: Page) => page.getByRole("status").filter({ hasText: "Saved." });
const links = (page: Page) => page.getByRole("group", { name: "Links" });
const sections = (page: Page) => page.getByRole("group", { name: "Sections" });
const cards = (list: Locator) => list.locator("li.card");
const labels = (page: Page) => links(page).getByLabel("Label", { exact: true });
const summary = (page: Page) => page.locator(".summary");
/** The links' labels read `want`, top to bottom. */
async function expectLabels(page: Page, want: string[]) {
  await expect(labels(page)).toHaveCount(want.length);
  for (const [i, v] of want.entries()) await expect(labels(page).nth(i)).toHaveValue(v);
}

type Menu = { id: string; title: string; links: { label: string }[]; sections?: { id: string; blockType: string }[] };

/** A menu saved through the API, opened on its edit screen as the Editor. */
async function openMenu(page: Page, api: APIRequestContext, data: Record<string, unknown> = {}) {
  const res = await api.post("/api/menus", {
    data: { title: uniqueTitle("Menu"), links: [{ label: "Alpha" }, { label: "Beta" }, { label: "Gamma" }], ...data },
  });
  expect(res.status(), await res.text()).toBe(201);
  const doc = (await res.json()) as Menu;
  await signIn(page, "editor");
  await page.goto(`/admin/collections/menus/${doc.id}/`);
  await expect(page.getByLabel(/^Title/)).toBeVisible();
  return doc;
}
/** What was typed is stored. Menus autosave, so any pause past the interval after the last
 * change (an accessibility scan on a slow runner) saves it all and leaves Save draft disabled,
 * with nothing to do: wait for the form to come clean rather than race the autosave to a click. */
async function settled(page: Page) {
  await expect(saveDraft(page)).toBeDisabled({ timeout: INTERVAL + 5000 });
  await expect(box(page).getByText(/\(autosaved\)$/)).toBeVisible();
}
const stored = async (api: APIRequestContext, id: string) => (await (await api.get(`/api/menus/${id}?draft=true`)).json()) as Menu;

/** Drags the row at `from` by its handle onto the middle of the row at `to`, then a little past
 * it, so it lands in that row's place. */
async function drag(page: Page, list: Locator, from: number, to: number) {
  const handle = cards(list).nth(from).locator(".handle");
  const target = (await cards(list).nth(to).boundingBox())!;
  const start = (await handle.boundingBox())!;
  await page.mouse.move(start.x + start.width / 2, start.y + start.height / 2);
  await page.mouse.down();
  const y = target.y + (to < from ? target.height / 4 : (target.height * 3) / 4);
  await page.mouse.move(start.x + start.width / 2, y, { steps: 8 });
  await page.mouse.up();
}

test.describe("arrays and blocks", { tag: "@cross" }, () => {
  test("rows reorder by buttons and by drag; keyboard only uses buttons", async ({ page, admin }) => {
    const doc = await openMenu(page, admin, { links: [{ label: "Alpha" }, { label: "Beta" }] });
    await expectLabels(page, ["Alpha", "Beta"]);

    // Keyboard: the button keeps focus on the moved row, and the move is announced.
    await links(page).getByRole("button", { name: "Move Row 1 down" }).focus();
    await page.keyboard.press("Enter");
    await expectLabels(page, ["Beta", "Alpha"]);
    // At the bottom its Move down is disabled, so focus is on its Move up.
    await expect(links(page).getByRole("button", { name: "Move Row 2 up" })).toBeFocused();
    await expect(links(page).getByRole("status")).toHaveText("Row 1 moved to position 2 of 2");

    // Add, by keyboard: the new row takes its defaults and its first field takes focus.
    await links(page).getByRole("button", { name: "Add row" }).focus();
    await page.keyboard.press("Enter");
    await expect(labels(page).nth(2)).toBeFocused();
    await page.keyboard.type("Gamma");
    await expect(links(page).getByLabel("Kind").nth(2)).toHaveValue("page");
    // At three rows (maxRows) nothing more can be added.
    await expect(links(page).getByRole("button", { name: "Add row" })).toBeDisabled();
    await expect(links(page).getByText("(at most 3)")).toBeVisible();
    await expect(links(page).getByRole("button", { name: "Duplicate Row 1" })).toBeDisabled();

    // Mouse: drag the last row to the top.
    await drag(page, links(page), 2, 0);
    await expectLabels(page, ["Gamma", "Beta", "Alpha"]);

    // Remove by mouse, duplicate by keyboard.
    await links(page).getByRole("button", { name: "Remove Row 2" }).click();
    await expectLabels(page, ["Gamma", "Alpha"]);
    await links(page).getByRole("button", { name: "Duplicate Row 2" }).focus();
    await page.keyboard.press("Enter");
    await expectLabels(page, ["Gamma", "Alpha", "Alpha"]);
    await expect(links(page).getByRole("button", { name: /^Row 3/ })).toBeFocused();
    await labels(page).nth(2).fill("Delta");
    await expectAccessible(page);

    await settled(page);
    expect((await stored(admin, doc.id)).links.map((l) => l.label)).toEqual(["Gamma", "Alpha", "Delta"]);
    await page.reload();
    await expectLabels(page, ["Gamma", "Alpha", "Delta"]);
  });

  test("minRows keeps the last row", async ({ page, admin }) => {
    await openMenu(page, admin, { links: [{ label: "Only" }] });
    await expect(links(page).getByRole("button", { name: "Remove Row 1" })).toBeDisabled();
    await expect(links(page).getByRole("button", { name: "Add row" })).toBeEnabled();
  });

  test("a condition inside an array row and one in a shared block", async ({ page, admin }) => {
    const doc = await openMenu(page, admin);
    await expect(links(page).getByLabel("Href")).toHaveCount(0);
    await links(page).getByLabel("Kind").nth(1).selectOption("external");
    // Only in that row.
    await expect(links(page).getByLabel("Href")).toHaveCount(1);
    await expect(cards(links(page)).nth(1).getByLabel("Href")).toBeVisible();
    await cards(links(page)).nth(1).getByLabel("Href").fill("https://example.com/");
    // The condition follows its row when the row moves.
    await links(page).getByRole("button", { name: "Move Row 2 up" }).click();
    await expect(cards(links(page)).nth(0).getByLabel("Href")).toHaveValue("https://example.com/");

    // A shared block's condition, written against its own fields, reads its row.
    await sections(page).getByRole("button", { name: "Add block" }).click();
    await sections(page).getByRole("button", { name: "Callout" }).click();
    await expect(sections(page).getByLabel("Warning code")).toHaveCount(0);
    await sections(page).getByLabel("Tone").selectOption("warning");
    await expect(sections(page).getByLabel("Warning code")).toBeVisible();
    await sections(page).getByLabel(/^Text/).fill("Mind the gap");
    // An inline block, headed by its type and first text.
    await sections(page).getByRole("button", { name: "Add block" }).click();
    await sections(page).getByRole("button", { name: "Hero" }).click();
    await sections(page).getByLabel("Heading", { exact: true }).fill("Welcome");
    await expect(sections(page).getByRole("button", { name: /^Hero: Welcome/ })).toBeVisible();
    await expectAccessible(page);

    await settled(page);
    const menu = await stored(admin, doc.id);
    expect(menu.sections).toMatchObject([{ blockType: "callout", tone: "warning", text: "Mind the gap" }, { blockType: "hero", heading: "Welcome" }]);
    expect(menu.links[0]).toMatchObject({ label: "Beta", kind: "external", href: "https://example.com/" });
  });

  test("an error in a collapsed row opens from its summary link", async ({ page, admin }) => {
    await openMenu(page, admin);
    await labels(page).nth(1).fill("A label far too long for it");
    const row = links(page).getByRole("button", { name: /^Row 2/ });
    await row.click();
    await expect(row).toHaveAttribute("aria-expanded", "false");

    await saveDraft(page).click();
    await expect(summary(page)).toBeFocused();
    const link = summary(page).getByRole("link");
    await expect(link).toHaveText("Label: must be at most 20 characters");
    // Saving opened the row, which is marked.
    await expect(row).toHaveAttribute("aria-expanded", "true");
    await expect(row).toContainText("(has errors)");
    await expectAccessible(page);

    // Closed again, the link opens it and focuses the field.
    await row.click();
    await expect(row).toHaveAttribute("aria-expanded", "false");
    await link.click();
    await expect(row).toHaveAttribute("aria-expanded", "true");
    await expect(labels(page).nth(1)).toBeFocused();
    await labels(page).nth(1).fill("Short");
    await expect(row).not.toContainText("(has errors)");
  });

  test("save and reload keep block order and ids", async ({ page, admin }) => {
    await withoutAutosave(page);
    const doc = await openMenu(page, admin, {
      sections: [
        { blockType: "hero", heading: "First" },
        { blockType: "callout", text: "Second" },
      ],
    });
    const [a, b] = doc.sections!.map((s) => s.id);
    await sections(page).getByRole("button", { name: "Move Hero: First (row 1) down" }).click();
    await sections(page).getByRole("button", { name: "Duplicate Hero: First (row 2)" }).click();
    await saveDraft(page).click();
    await expect(saved(page)).toBeVisible();
    const after = (await stored(admin, doc.id)).sections!;
    // Moved rows keep their ids; the copy got a new one.
    expect(after.map((s) => s.id).slice(0, 2)).toEqual([b, a]);
    expect(after[2].id).not.toBe(a);
    expect(after[2]).toMatchObject({ blockType: "hero", heading: "First" });
    await page.reload();
    await expect(sections(page).getByRole("button", { name: /^(Callout|Hero)/ })).toHaveText([/Callout: Second/, /Hero: First/, /Hero: First/]);
  });

  test("autosave with rows", async ({ page, admin }) => {
    const doc = await openMenu(page, admin, { links: [{ label: "Alpha" }] });
    await links(page).getByRole("button", { name: "Add row" }).click();
    await labels(page).nth(1).fill("Typed");
    await expect(box(page).getByText(/\(autosaved\)$/)).toBeVisible({ timeout: INTERVAL + 5000 });
    expect((await stored(admin, doc.id)).links.map((l) => l.label)).toEqual(["Alpha", "Typed"]);
    // The row is still the one being typed in, after the save handed back new values.
    await expect(labels(page).nth(1)).toBeFocused();
    await page.keyboard.type(" more");
    await expect(labels(page).nth(1)).toHaveValue("Typed more");
  });

  test("a row changed elsewhere opens the stale dialog, the list judged whole", async ({ page, admin }) => {
    await withoutAutosave(page);
    const doc = await openMenu(page, admin);
    await expect(box(page).locator("p").filter({ hasText: /^Status:/ })).toHaveText("Status: Draft");
    expect((await admin.patch(`/api/menus/${doc.id}`, { data: { links: [{ label: "Theirs" }] } })).status()).toBe(200);
    await labels(page).nth(0).fill("Mine");
    await saveDraft(page).click();
    const dialog = page.getByRole("dialog", { name: "Changed since you opened it" });
    await expect(dialog.getByRole("listitem")).toHaveText(["Links"]);
    await expect(dialog).toContainText("Saving replaces their Links with yours.");
    await dialog.getByRole("button", { name: "Save my changes" }).click();
    await expect(dialog).toHaveCount(0);
    await expect.poll(async () => (await stored(admin, doc.id)).links.map((l) => l.label)).toEqual(["Mine", "Beta", "Gamma"]);
  });
});

test.describe("arrays and blocks, more", { tag: "@cross" }, () => {
  test("a new row's default the caller can't create isn't sent", async ({ page }) => {
    await withoutAutosave(page);
    // links.flag has a default but no create access for an Editor.
    await signIn(page, "editor");
    await page.goto("/admin/collections/menus/new/");
    const title = uniqueTitle("Menu");
    await page.getByLabel(/^Title/).fill(title);
    await links(page).getByRole("button", { name: "Add row" }).click();
    await labels(page).nth(0).fill("Home");
    const sent = page.waitForRequest((r) => r.method() === "POST" && new URL(r.url()).pathname === "/api/menus");
    await saveDraft(page).click();
    expect((await sent).postDataJSON().links).toEqual([{ label: "Home", kind: "page" }]);
    await expect(page).toHaveURL(/\/menus\/[0-9a-f-]{36}\/$/);
    await expect(summary(page)).toHaveCount(0);
  });

  test("Tab out of the Add block menu closes it", async ({ page, admin }) => {
    await openMenu(page, admin);
    const add = sections(page).getByRole("button", { name: "Add block" });
    await add.click();
    await expect(add).toHaveAttribute("aria-expanded", "true");
    await expect(sections(page).getByRole("button", { name: "Callout" })).toBeFocused();
    // Out of the menu. macOS WebKit skips buttons on a plain Tab, so there focus leaves at once,
    // to nothing in the page.
    await page.keyboard.press("Tab");
    await page.keyboard.press("Tab");
    await expect(add).toHaveAttribute("aria-expanded", "false");
    await expect(sections(page).getByRole("button", { name: "Hero" })).toBeHidden();
  });

  test("a block type with a field the user can't write isn't offered, and one stored locks the list", async ({ page, admin }) => {
    // Embed's `html` is the Admin's alone to change.
    await openMenu(page, admin);
    const add = sections(page).getByRole("button", { name: "Add block" });
    await add.click();
    await expect(sections(page).getByRole("button", { name: "Hero" })).toBeVisible();
    await expect(sections(page).getByRole("button", { name: "Embed" })).toHaveCount(0);
    const res = await admin.post("/api/menus", { data: { title: uniqueTitle("Menu"), links: [{ label: "A" }], sections: [{ blockType: "embed", html: "<b>x</b>" }] } });
    expect(res.status(), await res.text()).toBe(201);
    await page.goto(`/admin/collections/menus/${((await res.json()) as Menu).id}/`);
    await expect(page.getByLabel(/^Title/)).toBeVisible();
    await expect(sections(page).getByRole("button", { name: /^Embed/ })).toBeVisible();
    await expect(sections(page).getByRole("button", { name: "Add block" })).toHaveCount(0);
  });

  test("Reload the saved version starts the rows afresh", async ({ page, admin }) => {
    await withoutAutosave(page);
    const doc = await openMenu(page, admin);
    const row = links(page).getByRole("button", { name: /^Row 1/ });
    await row.click();
    await expect(row).toHaveAttribute("aria-expanded", "false");
    expect((await admin.patch(`/api/menus/${doc.id}`, { data: { links: [{ label: "Theirs" }, { label: "Two" }] } })).status()).toBe(200);
    await page.getByLabel(/^Title/).fill(`${doc.title} mine`);
    await saveDraft(page).click();
    const dialog = page.getByRole("dialog", { name: "Changed since you opened it" });
    page.once("dialog", (d) => void d.accept());
    await dialog.getByRole("button", { name: "Reload the saved version" }).click();
    await expect(dialog).toHaveCount(0);
    await expectLabels(page, ["Theirs", "Two"]);
    await expect(row).toHaveAttribute("aria-expanded", "true");
  });
});

test("rows at 600 px wide stay usable", async ({ page, admin }) => {
  await page.setViewportSize({ width: 600, height: 900 });
  await openMenu(page, admin, { sections: [{ blockType: "hero", heading: "Narrow" }] });
  const buttons = cards(links(page)).first().locator(".acts button");
  await expect(buttons).toHaveCount(4);
  for (const b of await buttons.all()) {
    const r = (await b.boundingBox())!;
    expect(r.width).toBeGreaterThanOrEqual(24);
    expect(r.height).toBeGreaterThanOrEqual(24);
  }
  await expectAccessible(page);
});

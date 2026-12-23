import type { APIRequestContext, Page } from "@playwright/test";
import { everyKind, expect, expectAccessible, signIn, tab, test } from "./fixtures.ts";

/** A hidden collection of its own, so browser projects running at once don't share a list. */
async function made(admin: APIRequestContext, fields: unknown[]): Promise<string> {
  const slug = `fl_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 7)}`;
  const res = await admin.post("/api/admin/collections", { data: { slug, labels: { singular: "Note", plural: "Notes" }, admin: { hidden: true }, fields } });
  expect(res.status(), await res.text()).toBe(201);
  return slug;
}
/** The builder's live region; the editor view's sample publish box has one of its own. */
const said = (page: Page) => page.locator('main > section > [role="status"]');
const row = (page: Page, label: string) => page.getByRole("button", { name: new RegExp(`^${label}, `) });
/** Scrolls the page to its top and waits till it's there. Scrolled down, the rows above an open
 * panel sit under the sticky bar, which axe counts as overlapping targets. So axe runs
 * unscrolled here; keyboard.spec.ts checks that focus never lands under the sticky bar. */
async function atTop(page: Page) {
  // Firefox scrolls back to a focused control while the panel's layout settles, so focus
  // is let go first and the scroll tried again until it holds.
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  await expect.poll(() => page.evaluate(() => (window.scrollTo({ top: 0, behavior: "instant" }), window.scrollY))).toBe(0);
}
const order = (page: Page) =>
  page
    .getByRole("list", { name: "Fields in Notes" })
    .locator(":scope > li > .toggle .label")
    .allTextContents();

test.describe("the builder", { tag: "@cross" }, () => {
  test("Add field picks a type, asks its short form, and closes", async ({ page }) => {
    await signIn(page, "admin");
    await page.goto("/admin/content-types/edit/articles/?tab=fields");
    await expect(page.getByRole("heading", { name: "Articles › Edit fields", level: 1 })).toBeVisible();
    const open = page.getByRole("button", { name: "Add field" });
    await open.click();
    const dialog = page.getByRole("dialog", { name: "Add a field to Articles" });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("group")).toHaveCount(5);
    await expect(dialog.getByRole("radio", { name: "Text", exact: true })).toBeChecked();
    // The e2e install has a collection holding files, so Image or file is on.
    await expect(dialog.getByRole("radio", { name: "Image or file" })).toBeEnabled();
    await expectAccessible(page);

    await dialog.getByRole("radio", { name: "Dropdown" }).check();
    await dialog.getByRole("button", { name: "Add field" }).click();
    // A label and choices are needed, and each says so on the field.
    await expect(dialog.getByRole("textbox", { name: "Label", exact: true })).toBeFocused();
    await expect(dialog.getByText("Label is required")).toBeVisible();
    await expect(dialog.getByText("Choices is required")).toBeVisible();
    await expectAccessible(page);

    await dialog.getByRole("textbox", { name: "Label", exact: true }).fill("Café size");
    await expect(dialog.getByText("cafeSize", { exact: true })).toBeVisible();
    await dialog.getByRole("textbox", { name: "Label Row 1" }).fill("Small");
    await expect(dialog.getByRole("textbox", { name: "Stored value Row 1" })).toHaveValue("small");
    await dialog.getByRole("button", { name: "Add row" }).click();
    await expect(dialog.getByRole("textbox", { name: "Label Row 2" })).toBeFocused();
    await dialog.getByRole("textbox", { name: "Label Row 2" }).fill("Large");
    await expectAccessible(page);
    await dialog.getByRole("button", { name: "Add field" }).click();
    await expect(dialog).toBeHidden();

    // Cancel closes it too.
    await open.click();
    await expect(dialog).toBeVisible();
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();
  });

  test("fields are added, moved by keyboard and removed with undo", async ({ page, admin }) => {
    const slug = await made(admin, [
      { name: "title", type: "text", label: "Title" },
      { name: "summary", type: "textarea", label: "Summary" },
      { name: "seo", type: "group", label: "SEO", fields: [{ name: "image", type: "text", label: "Image" }] },
    ]);
    await signIn(page, "admin");
    await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
    await expect(page.getByRole("list", { name: "Fields in Notes" })).toBeVisible();
    await expectAccessible(page);

    await page.getByRole("button", { name: "Add field", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Add a field to Notes" });
    await expectAccessible(page);
    await dialog.getByRole("textbox", { name: "Label" }).fill("Subtitle");
    await dialog.getByRole("button", { name: "Add field" }).click();
    await expect(dialog).toBeHidden();
    // The new row is open, with focus on its Label (D7).
    await expect(row(page, "Subtitle")).toHaveAttribute("aria-expanded", "true");
    await expect(page.getByRole("textbox", { name: "Label" })).toBeFocused();
    await expectAccessible(page);

    await page.getByRole("button", { name: "Move Subtitle up" }).focus();
    await page.keyboard.press("Enter");
    await expect(said(page)).toHaveText("Moved Subtitle to position 3 of 4 in Notes.");
    await expect(page.getByRole("button", { name: "Move Subtitle up" })).toBeFocused();
    expect(await order(page)).toEqual(["Title", "Summary", "Subtitle", "SEO"]);

    await page.getByRole("button", { name: "More: Subtitle" }).click();
    await expect(page.getByRole("button", { name: "Move to…" })).toBeVisible();
    await expectAccessible(page);
    await page.getByRole("button", { name: "Move to…" }).click();
    await expect(page.getByRole("dialog", { name: "Move to…" })).toBeVisible();
    await expectAccessible(page);
    await page.getByRole("dialog").getByRole("button", { name: "Cancel" }).click();

    await page.getByRole("button", { name: "More: Summary" }).click();
    await page.getByRole("button", { name: "Delete" }).click();
    await expect(said(page)).toHaveText("Removed Summary. Undo it below the list.");
    await expect(row(page, "Subtitle")).toBeFocused();
    await expect(page.getByText("Removed when you save:")).toBeVisible();
    await expectAccessible(page);
    await page.getByRole("button", { name: "Undo" }).click();
    await expect(row(page, "Summary")).toBeFocused();
    expect(await order(page)).toEqual(["Title", "Summary", "Subtitle", "SEO"]);
  });

  test("drag reorders within a level and offers no target in a group", async ({ page, admin }) => {
    const slug = await made(admin, [
      { name: "first", type: "text", label: "First" },
      { name: "second", type: "text", label: "Second" },
      { name: "seo", type: "group", label: "SEO", fields: [{ name: "image", type: "text", label: "Image" }] },
    ]);
    await signIn(page, "admin");
    await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
    const handle = page.locator("li[data-row]").filter({ has: row(page, "First") }).locator(":scope > .handle");
    const box = async (label: string) => (await row(page, label).boundingBox())!;
    const from = (await handle.boundingBox())!;
    await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
    await page.mouse.down();
    // Over the group's field: no line, as that's another data level (R2).
    const image = await box("Image");
    await page.mouse.move(image.x + 10, image.y + image.height - 2, { steps: 5 });
    await expect(page.locator("li[data-line]")).toHaveCount(0);
    // Below Second's middle: it lands after it.
    const second = await box("Second");
    await page.mouse.move(second.x + 10, second.y + second.height - 2, { steps: 5 });
    await expect(page.locator("li[data-line=after]")).toHaveCount(1);
    await page.mouse.up();
    await expect(said(page)).toHaveText("Moved First to position 2 of 3 in Notes.");
    expect(await order(page)).toEqual(["Second", "First", "SEO"]);
  });

  test("leaving a changed content type asks first", async ({ page, admin }) => {
    const slug = await made(admin, [{ name: "title", type: "text", label: "Title" }]);
    await signIn(page, "admin");
    await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
    await row(page, "Title").click();
    await page.getByRole("textbox", { name: "Label" }).fill("Heading");
    const asked = page.waitForEvent("dialog");
    void page.getByRole("link", { name: "Dashboard" }).click();
    const question = await asked;
    expect(question.message()).toBe("Leave without saving? Your changes to Notes will be lost.");
    await question.dismiss();
    await expect(page).toHaveURL(new RegExp(`/content-types/edit/${slug}/`));
    await expect(page.getByRole("heading", { name: "Notes › Edit fields", level: 1 })).toBeVisible();
  });

  test("a saved text field shows Holds one value read-only; a new one has the checkbox", async ({ page, admin }) => {
    const slug = await made(admin, [{ name: "title", type: "text", label: "Title" }]);
    await signIn(page, "admin");
    await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
    await row(page, "Title").click();
    const saved = page.locator("li.row", { has: row(page, "Title") });
    await expect(saved.getByRole("heading", { name: "Basics" })).toBeVisible();
    await expect(saved.getByText("Holds one value")).toBeVisible();
    await expect(
      saved.getByText("To change this, add a new field with the setting you want and remove this one. What's stored now doesn't fit the other shape."),
    ).toBeVisible();
    await expect(saved.getByRole("checkbox", { name: "Holds a list of values" })).toHaveCount(0);
    await expectAccessible(page);

    await page.getByRole("button", { name: "Add field", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Add a field to Notes" });
    await dialog.getByRole("textbox", { name: "Label" }).fill("Tags");
    await dialog.getByRole("button", { name: "Add field" }).click();
    await expect(dialog).toBeHidden();
    const fresh = page.locator("li.row", { has: row(page, "Tags") });
    await fresh.getByRole("checkbox", { name: "Holds a list of values" }).check();
    await expect(fresh.getByRole("textbox", { name: "Max items" })).toBeVisible();
    await expect(saved.getByText("Holds one value")).toHaveCount(0);
    await expectAccessible(page);
  });
  test("Show only when… and The person who creates it are set in the Display and Default value sections", async ({ page, admin }) => {
    const slug = await made(admin, [
      { name: "title", type: "text", label: "Title" },
      { name: "kind", type: "select", label: "Kind", options: ["video", "text"] },
      { name: "link", type: "url", label: "Link" },
      { name: "author", type: "relationship", label: "Author", relationTo: "users" },
    ]);
    await signIn(page, "admin");
    await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
    await row(page, "Link").click();
    const link = page.locator("li.row", { has: row(page, "Link") });
    const when = link.getByRole("group", { name: "Show only when…" });
    await when.getByRole("combobox", { name: "Field" }).selectOption({ label: "Kind" });
    await when.getByRole("combobox", { name: "Condition" }).selectOption({ label: "is" });
    await when.getByRole("combobox", { name: "Value" }).selectOption("video");
    await expect(when.getByRole("combobox", { name: "Value" })).toHaveValue("video");
    await atTop(page);
    await expectAccessible(page);
    // Closed and opened again, the row reads the condition back from the draft.
    await row(page, "Link").click();
    await row(page, "Link").click();
    await expect(when.getByRole("combobox", { name: "Field" })).toHaveValue("kind");
    await expect(when.getByRole("combobox", { name: "Condition" })).toHaveValue("equals");
    await expect(when.getByRole("combobox", { name: "Value" })).toHaveValue("video");
    await expect(link.getByText(/^Fix this:/)).toHaveCount(0);

    await row(page, "Author").click();
    const author = page.locator("li.row", { has: row(page, "Author") });
    await author.getByRole("checkbox", { name: "The person who creates it" }).check();
    await expect(author.getByRole("radio", { name: "Only Admins can change it afterwards" })).toBeChecked();
    await author.getByRole("radio", { name: "Admins and Editors can change it" }).check();
    await expect(author.getByRole("radio", { name: "Admins and Editors can change it" })).toBeChecked();
    await expect(author.getByRole("radio", { name: "Only Admins can change it afterwards" })).not.toBeChecked();
    // The rules show in Default value alone, not again under Advanced.
    await expect(author.getByRole("heading", { name: "Advanced" })).toHaveCount(0);
    await atTop(page);
    await expectAccessible(page);
  });

  test("the editor view hides and shows a field by its Show only when… condition", async ({ page, admin }) => {
    const slug = await made(admin, [
      { name: "title", type: "text", label: "Title" },
      { name: "kind", type: "select", label: "Kind", options: ["video", "text"] },
      { name: "link", type: "url", label: "Link" },
    ]);
    await signIn(page, "admin");
    await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
    const view = page.getByRole("region", { name: "Editor view: how writers see Notes" });
    await expect(view.getByRole("textbox", { name: "Link" })).toBeVisible();
    await row(page, "Link").click();
    const when = page.locator("li.row", { has: row(page, "Link") }).getByRole("group", { name: "Show only when…" });
    await when.getByRole("combobox", { name: "Field" }).selectOption({ label: "Kind" });
    await when.getByRole("combobox", { name: "Condition" }).selectOption({ label: "is" });
    await when.getByRole("combobox", { name: "Value" }).selectOption("video");
    // Kind is empty in the view, so Link goes; picking video brings it back.
    await expect(view.getByRole("textbox", { name: "Link" })).toBeHidden();
    await view.getByRole("combobox", { name: "Kind" }).selectOption("video");
    await expect(view.getByRole("textbox", { name: "Link" })).toBeVisible();
    await view.getByRole("combobox", { name: "Kind" }).selectOption("text");
    await expect(view.getByRole("textbox", { name: "Link" })).toBeHidden();
  });

  test("the editor view updates as fields are added and selected", async ({ page, admin }) => {
    const slug = await made(admin, [{ name: "title", type: "text", label: "Title" }]);
    await signIn(page, "admin");
    await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
    const view = page.getByRole("region", { name: "Editor view: how writers see Notes" });
    await expect(view.getByRole("heading", { name: "Add new note" })).toBeVisible();
    await expect(view.getByRole("textbox", { name: "Title" })).toBeVisible();
    await expect(view.getByRole("group", { name: "sample only" }).getByRole("button", { name: "Create" })).toBeDisabled();

    await page.getByRole("button", { name: "Add field" }).click();
    const dialog = page.getByRole("dialog", { name: "Add a field to Notes" });
    await dialog.getByRole("textbox", { name: "Label", exact: true }).fill("Subtitle");
    await dialog.getByRole("button", { name: "Add field" }).click();
    await expect(view.getByRole("textbox", { name: "Subtitle" })).toBeVisible();
    // What's typed in the view stays through a change to the draft.
    await view.getByRole("textbox", { name: "Title", exact: true }).fill("Kept");
    await page.locator("li.row", { has: row(page, "Subtitle") }).getByRole("textbox", { name: "Label", exact: true }).fill("Strapline");
    await expect(view.getByRole("textbox", { name: "Strapline" })).toBeVisible();
    await expect(view.getByRole("textbox", { name: "Title", exact: true })).toHaveValue("Kept");
    // The open row's field is outlined in the view.
    await expect(view.locator(".frame.selected").getByRole("textbox", { name: "Strapline" })).toBeVisible();
    await atTop(page);
    await expectAccessible(page);

    // Edit field comes after the field's own controls, and takes focus to its row.
    await view.getByRole("textbox", { name: "Title", exact: true }).focus();
    await tab(page);
    await expect(page.locator(":focus")).toHaveAccessibleName("Edit field Title");
    await page.keyboard.press("Enter");
    await expect(row(page, "Title")).toBeFocused();
    await expect(row(page, "Title")).toHaveAttribute("aria-expanded", "true");

    // Under 1100 px the view is a tab of its own.
    await page.setViewportSize({ width: 1000, height: 720 });
    await expect(view).toBeHidden();
    await page.getByRole("link", { name: "Editor view" }).click();
    await expect(view).toBeVisible();
    await expect(page.getByRole("list", { name: "Fields in Notes" })).toBeHidden();
    // Switching tabs keeps the draft, and what was typed.
    await expect(view.getByRole("textbox", { name: "Strapline" })).toBeVisible();
    await expect(view.getByRole("textbox", { name: "Title", exact: true })).toHaveValue("Kept");
    await expectAccessible(page);
    await view.getByRole("textbox", { name: "Title", exact: true }).focus();
    await tab(page);
    await page.keyboard.press("Enter");
    await expect(row(page, "Title")).toBeFocused();
    await expect(page).toHaveURL(/tab=fields/);

    // Wider again, the tab gives way to the list with the view beside it.
    await page.getByRole("link", { name: "Editor view" }).click();
    await expect(page).toHaveURL(/tab=view/);
    await page.setViewportSize({ width: 1280, height: 720 });
    await expect(page).toHaveURL(/tab=fields/);
    await expect(page.getByRole("list", { name: "Fields in Notes" })).toBeVisible();
    await expect(view).toBeVisible();
  });

  test("link, join and virtual settings are set in the field's panel", async ({ page, admin }) => {
    const slug = await made(admin, [
      { name: "title", type: "text", label: "Title" },
      { name: "topic", type: "relationship", label: "Topic", relationTo: "topics" },
      { name: "cover", type: "upload", label: "Cover", relationTo: "photos" },
    ]);
    await signIn(page, "admin");
    await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
    await row(page, "Topic").click();
    const topic = page.locator("li.row", { has: row(page, "Topic") });
    await expect(topic.getByRole("group", { name: "Links to" }).getByRole("checkbox", { name: "Topics" })).toBeChecked();
    await expect(topic.getByText("Don't see it? Create the content type first.")).toBeVisible();
    await topic.getByRole("checkbox", { name: "Holds several links" }).check();
    await expect(topic.getByRole("textbox", { name: "Max items" })).toBeVisible();
    await topic.getByRole("combobox", { name: "Populate at most N levels deep" }).selectOption("2");
    const only = topic.getByRole("group", { name: "Only offer items that match…" });
    await only.getByRole("button", { name: "Filter" }).click();
    await only.getByRole("textbox", { name: "Value" }).fill("News");
    await atTop(page);
    await expectAccessible(page);
    await only.getByRole("button", { name: "Apply filters" }).click();
    await expect(only.getByRole("button", { name: /^Remove filter: / })).toBeVisible();

    await row(page, "Cover").click();
    const cover = page.locator("li.row", { has: row(page, "Cover") });
    await cover.getByRole("combobox", { name: "Show a preview" }).selectOption("false");
    await row(page, "Title").click();
    const title = page.locator("li.row", { has: row(page, "Title") });
    await title.getByRole("checkbox", { name: "Value from linked content" }).check();
    await expect(title.getByRole("combobox", { name: "Link field here" })).toHaveValue("cover");
    await expect(title.getByRole("combobox", { name: "Field to show" })).toHaveValue("alt");
    await atTop(page);
    await expectAccessible(page);
  });

  test("container settings: block types, rich text tools and tabs", async ({ page, admin }) => {
    const slug = await made(admin, [
      { name: "title", type: "text", label: "Title" },
      { name: "layout", type: "blocks", label: "Layout", blocks: [{ slug: "hero", labels: { singular: "Hero", plural: "Heroes" }, fields: [{ name: "heading", type: "text", label: "Heading" }] }] },
      { name: "body", type: "richText", label: "Body", features: ["bold", "link", "block"], relationTo: ["topics"], blocks: [{ slug: "quote", fields: [] }] },
      { type: "tabs", tabs: [{ label: "Main", fields: [{ name: "lede", type: "text", label: "Lede" }] }] },
    ]);
    await signIn(page, "admin");
    await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
    await row(page, "Layout").click();
    const layout = page.locator("li.row", { has: row(page, "Layout") });
    const types = layout.getByRole("group", { name: "Block types" });
    await expect(types.getByText("Slug: hero (fixed)")).toBeVisible();
    // By keyboard, focus follows each step and never drops to the page.
    await types.getByRole("button", { name: "Add block type" }).focus();
    await page.keyboard.press("Enter");
    await expect(types.getByRole("button", { name: "New block type" })).toBeFocused();
    await types.getByRole("combobox", { name: "Use a shared block" }).selectOption("callout");
    await expect(types.getByText("Shared: Callout")).toBeVisible();
    const edit = types.getByRole("link", { name: "Edit it" });
    await expect(edit).toHaveAttribute("href", "/admin/content-types/edit/callout/?tab=fields");
    await expect(edit).toBeFocused();
    // macOS WebKit's Tab skips links, so the next control is focused directly.
    await types.getByRole("button", { name: "Remove from here" }).focus();
    await page.keyboard.press("Enter");
    await expect(types.getByRole("button", { name: "Add block type" })).toBeFocused();
    await page.keyboard.press("Enter");
    await page.keyboard.press("Enter");
    await expect(types.getByLabel("Singular").last()).toBeFocused();
    await page.keyboard.type("Pull quote");
    await expect(types.getByRole("textbox", { name: "Slug" })).toHaveValue("pull_quote");
    await expect(page.getByRole("button", { name: "Add field to Pull quote" })).toBeVisible();
    await atTop(page);
    await expectAccessible(page);

    await row(page, "Body").click();
    const body = page.locator("li.row", { has: row(page, "Body") });
    const tools = body.getByRole("group", { name: "Tools" });
    await expect(tools.getByRole("checkbox", { name: "Blocks", exact: true })).toBeDisabled();
    await expect(tools.getByRole("checkbox", { name: "Blocks", exact: true })).toHaveAccessibleDescription("Turn off Blocks in the text first");
    await tools.getByRole("checkbox", { name: "All tools" }).check();
    await body.getByRole("group", { name: "Links and embeds may point at" }).getByRole("checkbox", { name: "Photos" }).check();
    await body.getByRole("group", { name: "Images and files in the text" }).getByRole("checkbox", { name: "Photos" }).check();
    await expect(page.getByRole("button", { name: "Add field to File from Photos" })).toBeVisible();
    await atTop(page);
    await expectAccessible(page);

    await row(page, "Tabs").click();
    const tabs = page.locator("li.row", { has: row(page, "Tabs") });
    const main = tabs.getByRole("group", { name: "Main" });
    await main.getByRole("checkbox", { name: "Store fields under a name" }).check();
    await expect(main.getByText("Lede will start empty in Main. What's in it now is removed when you save.")).toBeVisible();
    await expect(main.getByRole("button", { name: "Remove Main" })).toBeDisabled();
    await atTop(page);
    await expectAccessible(page);
    await main.getByRole("button", { name: "Move anyway" }).click();
    await expect(main.getByRole("textbox", { name: "Name in the API" })).toHaveValue("main");
    await tabs.getByRole("button", { name: "Add tab" }).click();
    await expect(tabs.getByRole("group", { name: "Tab 2" }).getByRole("textbox", { name: "Label" })).toBeFocused();
  });

  test("the Settings tab writes the type's own options, and the editor view follows them", async ({ page, admin }) => {
    const slug = await made(admin, [
      { name: "title", type: "text", label: "Title" },
      { name: "slug", type: "slug", label: "Slug", from: "title" },
      { name: "kind", type: "radio", label: "Kind", options: ["video", "text"] },
    ]);
    await signIn(page, "admin");
    // What's typed in the sample stays while the Settings tab is open.
    await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
    const view = page.getByRole("region", { name: "Editor view: how writers see Notes" });
    await view.getByRole("textbox", { name: "Title", exact: true }).fill("Kept");
    const tabs = page.getByRole("navigation", { name: "Edit fields" });
    await tabs.getByRole("link", { name: "Settings" }).click();
    const settings = page.getByRole("region", { name: "Settings" });
    await expect(settings.getByRole("heading", { name: "Names", level: 2 })).toBeVisible();
    await expect(settings.getByText(`Slug: ${slug} (fixed)`)).toBeVisible();
    await expect(settings.getByRole("checkbox", { name: "Hide from the sidebar" })).toBeChecked();
    await atTop(page);
    await expectAccessible(page);

    await settings.getByRole("textbox", { name: "Singular" }).fill("Memo");
    await settings.getByRole("checkbox", { name: "Drafts: save work before it's published" }).check();
    await settings.getByRole("checkbox", { name: /^Save drafts automatically every/ }).check();
    await settings.getByRole("textbox", { name: /^Save drafts automatically every/ }).fill("3");
    // The permalink is checked as it's typed, and the picker puts a field where the cursor is.
    const permalink = settings.getByRole("textbox", { name: "Permalink" });
    await permalink.fill("memos/");
    await expect(permalink).toHaveAttribute("aria-invalid", "true");
    await permalink.fill("/memos/");
    await settings.getByRole("combobox", { name: "insert:" }).selectOption({ label: "Slug" });
    await expect(permalink).toHaveValue("/memos/{slug}");
    await expect(permalink).toBeFocused();
    await expect(permalink).not.toHaveAttribute("aria-invalid", "true");
    // Columns move by their buttons, and focus stays on the one pressed.
    const columns = settings.getByRole("group", { name: "Columns" });
    await columns.getByRole("checkbox", { name: "Title" }).check();
    await columns.getByRole("checkbox", { name: "Updated" }).check();
    await columns.getByRole("button", { name: "Move Updated up" }).click();
    await expect(columns.getByRole("button", { name: "Move Updated down" })).toBeFocused();
    await atTop(page);
    await expectAccessible(page);

    // Back on Fields, the editor view draws what the settings say, and kept what was typed.
    await tabs.getByRole("link", { name: "Fields" }).click();
    await expect(view.getByRole("heading", { name: "Add new memo" })).toBeVisible();
    await expect(view.getByRole("textbox", { name: "Title", exact: true })).toHaveValue("Kept");
    // The Settings tab's styles leave step 1's editors alone: radios still stack.
    const [a, b] = [await view.getByRole("radio", { name: "video" }).boundingBox(), await view.getByRole("radio", { name: "text" }).boundingBox()];
    expect(b!.y).toBeGreaterThan(a!.y + a!.height / 2);
    await expect(view.getByRole("group", { name: "sample only" }).getByRole("button", { name: "Save draft" })).toBeDisabled();
    await expect(view.getByText("Permalink:")).toBeVisible();
    // And the draft kept them through the switch.
    await tabs.getByRole("link", { name: "Settings" }).click();
    await expect(settings.getByRole("textbox", { name: "Permalink" })).toHaveValue("/memos/{slug}");
    await expect(settings.getByRole("textbox", { name: /^Save drafts automatically every/ })).toHaveValue("3");

    // A type-level error from the Fields tab leads to its control, named by its section.
    await settings.getByRole("textbox", { name: "Permalink" }).fill("memos");
    await tabs.getByRole("link", { name: "Fields" }).click();
    await page.getByRole("link", { name: /^Permalink: Start the URL/ }).click();
    await expect(page).toHaveURL(/\?tab=settings$/);
    await expect(settings.getByRole("textbox", { name: "Permalink" })).toBeFocused();
    await atTop(page);
    await expectAccessible(page);
  });

  // One test a kind, each opening its own row: 24 axe runs in one test passed two minutes on
  // CI's Firefox.
  test.describe("a row open of every kind passes axe", () => {
    let slug = "";
    test.beforeAll(async ({ admin }) => {
      slug = `fl_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 7)}`;
      const res = await admin.post("/api/admin/collections", { data: { slug, labels: { singular: "Note", plural: "Notes" }, admin: { hidden: true }, fields: everyKind(slug) } });
      expect(res.status(), await res.text()).toBe(201);
    });
    for (const [i, field] of everyKind("x").entries()) {
      test(`${field.label ?? field.type}`, async ({ page }) => {
        await signIn(page, "admin");
        await page.goto(`/admin/content-types/edit/${slug}/?tab=fields`);
        const rows = page.getByRole("list", { name: "Fields in Notes" }).locator(":scope > li > .toggle");
        await expect(rows).toHaveCount(everyKind(slug).length);
        await rows.nth(i).click();
        await expect(rows.nth(i)).toHaveAttribute("aria-expanded", "true");
        await atTop(page);
        await expectAccessible(page);
      });
    }
  });

  test("Files asks before it's turned on, and the largest file stays within the server's limit", async ({ page, admin }) => {
    const slug = await made(admin, [{ name: "alt", type: "text", label: "Alt" }]);
    await signIn(page, "admin");
    await page.goto(`/admin/content-types/edit/${slug}/?tab=settings`);
    const files = page.getByRole("group", { name: "Files" });
    const hold = files.getByRole("checkbox", { name: "Hold files" });
    // It stays off till the question's answered, so it's clicked, not checked.
    await hold.click();
    await expect(hold).not.toBeChecked();
    const ask = page.getByRole("dialog", { name: "Hold files?" });
    await expect(ask).toContainText("Each note gets a file upload, and the media library shows it.");
    await expectAccessible(page);
    await ask.getByRole("button", { name: "Hold files" }).click();
    await expect(hold).toBeChecked();
    await expect(hold).toBeFocused();

    const largest = files.getByRole("textbox", { name: "Largest file (MB)" });
    await largest.fill("1000000");
    await expect(largest).toHaveAttribute("aria-invalid", "true");
    await expect(files.getByText(/^Up to .* MB, this server's limit$/)).toBeVisible();
    await largest.fill("5");
    await expect(largest).not.toHaveAttribute("aria-invalid", "true");
    await expect(files.getByRole("combobox", { name: "Storage" })).toHaveValue("default");
    await atTop(page);
    await expectAccessible(page);
  });
});

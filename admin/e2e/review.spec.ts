import type { APIRequestContext, Locator, Page } from "@playwright/test";
import { ADMIN, PASSWORD, apiAs, expect, expectAccessible, ownInstall, signIn, test, uniqueTitle } from "./fixtures.ts";
import { png } from "./media.ts";

// Review and save (D11) against the real server: each change is made in the builder, reviewed,
// saved, and checked through the API, with counts from documents the test makes itself.

type Labels = { singular: string; plural: string };
const id = () => `${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;

/** A hidden collection of its own, so browser projects running at once don't share it. */
async function made(admin: APIRequestContext, fields: unknown[], extra: Record<string, unknown> = {}, labels: Labels = { singular: "Note", plural: "Notes" }) {
  const slug = `rv_${id()}`;
  const res = await admin.post("/api/admin/collections", { data: { slug, labels, admin: { hidden: true }, fields, ...extra } });
  expect(res.status(), await res.text()).toBe(201);
  return slug;
}
/** A document made through the API: its id. */
async function doc(api: APIRequestContext, slug: string, data: Record<string, unknown>) {
  const res = await api.post(`/api/${slug}`, { data });
  expect(res.status(), await res.text()).toBe(201);
  return ((await res.json()) as { id: string }).id;
}
const read = async (api: APIRequestContext, slug: string, docId: string) =>
  (await (await api.get(`/api/${slug}/${docId}?depth=0`)).json()) as Record<string, unknown>;
const schemaOf = async (api: APIRequestContext, slug: string) =>
  ((await (await api.get(`/api/admin/collections/${slug}`)).json()) as { schema: { fields: Record<string, unknown>[]; versions?: unknown } }).schema;

const row = (page: Page, label: string) => page.getByRole("button", { name: new RegExp(`^${label.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}, `) });
const rowBox = (page: Page, label: string) => page.locator("li.row", { has: row(page, label) });
const reviewButton = (page: Page) => page.getByRole("button", { name: "Review and save" });
const dialog = (page: Page) => page.getByRole("dialog", { name: /^Review changes to / });
/** The review's lines, each its text. */
async function said(box: Locator) {
  return (await box.locator("li > div").allTextContents()).map((t) => t.trim());
}

async function open(page: Page, slug: string, tab = "fields") {
  await page.goto(`/admin/content-types/edit/${slug}/?tab=${tab}`);
  await expect(page.getByRole("heading", { level: 1, name: /› Edit fields$/ })).toBeVisible();
}

/** Adds a field through the type picker; `more` fills the type's short form. */
async function add(page: Page, type: string, label: string, more?: (d: Locator) => Promise<void>, to = "Add field") {
  await page.getByRole("button", { name: to, exact: true }).click();
  const d = page.getByRole("dialog", { name: /^Add a field to / });
  await d.getByRole("radio", { name: type, exact: true }).check();
  if (label) await d.getByRole("textbox", { name: /^(Label|Title|First tab)$/ }).fill(label);
  await more?.(d);
  await d.getByRole("button", { name: "Add field" }).click();
  await expect(d).toBeHidden();
}
const choices = (...labels: string[]) => async (d: Locator) => {
  for (const [i, l] of labels.entries()) {
    if (i) await d.getByRole("button", { name: "Add row" }).click();
    await d.getByRole("textbox", { name: `Label Row ${i + 1}` }).fill(l);
  }
};

/** [Review and save], then the review's lines once it's drawn. */
async function review(page: Page) {
  await reviewButton(page).click();
  await expect(dialog(page).getByRole("heading", { level: 3 }).first()).toBeVisible();
  await expectAccessible(page);
  return dialog(page);
}

test.describe("every kind through the type picker", { tag: "@cross" }, () => {
  test("Basic: every kind is added through the type picker, saved, and holds a value", async ({ page, admin }) => {
    const slug = await made(admin, [{ name: "title", type: "text", label: "Title" }]);
    await signIn(page, "admin");
    await open(page, slug);
    await add(page, "Text", "Line");
    await add(page, "Paragraph text", "Lines");
    await add(page, "Number", "Count");
    await add(page, "Yes / No", "Done");
    await add(page, "Date", "Day");
    await add(page, "Email", "Mail");
    await add(page, "Web address", "Site");
    await add(page, "Slug (part of the URL)", "Path");
    const box = await review(page);
    expect(await said(box)).toEqual([
      "Adds Line (Text).",
      "Adds Lines (Paragraph text).",
      "Adds Count (Number).",
      "Adds Done (Yes / No).",
      "Adds Day (Date).",
      "Adds Mail (Email).",
      "Adds Site (Web address).",
      "Adds Path (Slug (part of the URL)).",
      // A slug is unique, so it gets an index.
      "Makes Path faster to filter and sort.",
    ]);
    await box.getByRole("button", { name: "Save changes" }).click();
    await expect(page.getByRole("main").getByText("Saved. Notes now has 9 fields.")).toBeVisible();
    await expect(page.getByRole("button", { name: "No changes" })).toBeDisabled();
    await expectAccessible(page);

    const values = { title: "Kinds", line: "one", lines: "two\nlines", count: 4.5, done: true, mail: "a@example.com", site: "https://example.com/a", path: "kinds-here" };
    const stored = await read(admin, slug, await doc(admin, slug, { ...values, day: "2026-12-14T10:30:00.000Z" }));
    expect(stored).toMatchObject(values);
    expect(Date.parse(stored.day as string)).toBe(Date.parse("2026-12-14T10:30:00Z"));
  });

  test("Choices: every kind is added through the type picker, saved, and holds a value", async ({ page, admin }) => {
    const slug = await made(admin, [{ name: "title", type: "text", label: "Title" }]);
    await signIn(page, "admin");
    await open(page, slug);
    await add(page, "Dropdown", "Size", choices("Small", "Large"));
    await add(page, "Radio buttons", "Side", choices("Left", "Right"));
    const box = await review(page);
    expect(await said(box)).toEqual(["Adds Size (Dropdown).", "Adds Side (Radio buttons)."]);
    await box.getByRole("button", { name: "Save changes" }).click();
    await expect(page.getByRole("main").getByText("Saved. Notes now has 3 fields.")).toBeVisible();

    const values = { title: "Picked", size: "large", side: "left" };
    expect(await read(admin, slug, await doc(admin, slug, values))).toMatchObject(values);
    // A value that isn't a choice is refused, so the options were saved too.
    expect((await admin.post(`/api/${slug}`, { data: { title: "Wrong", size: "huge" } })).status()).toBe(422);
  });

  test("Content: every kind is added through the type picker, saved, and holds a value", async ({ page, admin }) => {
    const tags = { singular: `Tag ${id()}`, plural: `Tags ${id()}` };
    const shots = { singular: `Shot ${id()}`, plural: `Shots ${id()}` };
    const tagSlug = await made(admin, [{ name: "name", type: "text", label: "Name" }], {}, tags);
    const shotSlug = await made(admin, [{ name: "alt", type: "text", label: "Alt" }], { upload: { mimeTypes: ["image/*"] } }, shots);
    const slug = await made(admin, [{ name: "title", type: "text", label: "Title" }]);
    await signIn(page, "admin");
    await open(page, slug);
    await add(page, "Rich text", "Body");
    await add(page, "Image or file", "Cover", (d) => d.getByRole("checkbox", { name: shots.plural, exact: true }).check());
    await add(page, "Link to other content", "Topic", (d) => d.getByRole("checkbox", { name: tags.plural, exact: true }).check());
    await add(page, "Group", "Extras");
    await add(page, "Text", "Note", undefined, "Add field to Extras");
    await add(page, "Repeater", "Rows");
    await add(page, "Text", "Cell", undefined, "Add field to Rows");
    await add(page, "Flexible content (blocks)", "Layout", (d) => d.getByRole("textbox", { name: "Block type label" }).fill("Hero"));
    await add(page, "Text", "Heading", undefined, "Add field to Hero");
    const box = await review(page);
    // What's inside a new field comes with it, unsaid.
    expect(await said(box)).toEqual([
      "Adds Body (Rich text).",
      "Adds Cover (Image or file).",
      "Adds Topic (Link to other content).",
      "Adds Extras (Group).",
      "Adds Rows (Repeater).",
      "Adds Layout (Flexible content (blocks)).",
    ]);
    await box.getByRole("button", { name: "Save changes" }).click();
    await expect(page.getByRole("main").getByText("Saved. Notes now has 7 fields.")).toBeVisible();

    const tag = await doc(admin, tagSlug, { name: "News" });
    const shot = await admin.post(`/api/${shotSlug}?wait=true`, { multipart: { file: png("cover.png"), _data: JSON.stringify({ alt: "A cover" }) } });
    expect(shot.status(), await shot.text()).toBe(201);
    const cover = ((await shot.json()) as { id: string }).id;
    const body = { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "Hello" }] }] };
    const stored = await read(
      admin,
      slug,
      await doc(admin, slug, {
        title: "Full",
        body,
        cover,
        topic: tag,
        extras: { note: "inside" },
        rows: [{ cell: "first" }, { cell: "second" }],
        layout: [{ blockType: "hero", heading: "Big" }],
      }),
    );
    expect(stored).toMatchObject({ title: "Full", body, cover, topic: tag, extras: { note: "inside" } });
    expect((stored.rows as { cell: string }[]).map((r) => r.cell)).toEqual(["first", "second"]);
    expect(stored.layout).toMatchObject([{ blockType: "hero", heading: "Big" }]);
  });

  test("Layout: every kind is added through the type picker, saved, and holds a value", async ({ page, admin }) => {
    const slug = await made(admin, [{ name: "title", type: "text", label: "Title" }]);
    await signIn(page, "admin");
    await open(page, slug);
    await add(page, "Side by side (row)", "");
    await add(page, "Text", "Left", undefined, "Add field to Side by side (row)");
    await add(page, "Collapsible section", "More");
    await add(page, "Text", "Hidden", undefined, "Add field to More");
    await add(page, "Tabs", "Main");
    await add(page, "Text", "Lede", undefined, "Add field to Main");
    const box = await review(page);
    // Rows, collapsibles and tabs store nothing: only the fields in them are said.
    expect(await said(box)).toEqual(["Adds Left (Text).", "Adds Hidden (Text).", "Adds Lede (Text)."]);
    await box.getByRole("button", { name: "Save changes" }).click();
    await expect(page.getByRole("main").getByText("Saved. Notes now has 4 fields.")).toBeVisible();

    const values = { title: "Laid out", left: "l", hidden: "h", lede: "m" };
    expect(await read(admin, slug, await doc(admin, slug, values))).toMatchObject(values);
    const fields = (await schemaOf(admin, slug)).fields;
    expect(fields.map((f) => f.type)).toEqual(["text", "row", "collapsible", "tabs"]);
  });

  test("Advanced: every kind is added through the type picker, saved, and holds a value", async ({ page, admin }) => {
    const tags = { singular: `Tag ${id()}`, plural: `Tags ${id()}` };
    const tagSlug = await made(admin, [{ name: "name", type: "text", label: "Name" }], {}, tags);
    const slug = await made(admin, [
      { name: "title", type: "text", label: "Title" },
      { name: "topic", type: "relationship", label: "Topic", relationTo: tagSlug },
    ]);
    // Something that links here, for the join.
    const comments = { singular: `Comment ${id()}`, plural: `Comments ${id()}` };
    const commentSlug = await made(
      admin,
      [
        { name: "text", type: "text", label: "Text" },
        { name: "note", type: "relationship", label: "On", relationTo: slug },
      ],
      {},
      comments,
    );
    await signIn(page, "admin");
    await open(page, slug);
    await add(page, "Code", "Snippet");
    await add(page, "JSON", "Data");
    await add(page, "Map point", "Spot");
    await add(page, "Items that link here (join)", "Replies");
    await add(page, "Value from linked content (virtual)", "Topic name");
    const box = await review(page);
    expect(await said(box)).toEqual([
      "Adds Snippet (Code).",
      "Adds Data (JSON).",
      "Adds Spot (Map point).",
      "Adds Replies (Items that link here (join)).",
      "Adds Topic name (Value from linked content (virtual)).",
    ]);
    await box.getByRole("button", { name: "Save changes" }).click();
    await expect(page.getByRole("main").getByText("Saved. Notes now has 7 fields.")).toBeVisible();

    const tag = await doc(admin, tagSlug, { name: "News" });
    const values = { title: "Odd", snippet: "let x = 1;", data: { a: [1, 2] }, spot: [-0.1276, 51.5072], topic: tag };
    const odd = await doc(admin, slug, values);
    const reply = await doc(admin, commentSlug, { text: "Nice", note: odd });
    const stored = (await (await admin.get(`/api/${slug}/${odd}?depth=1`)).json()) as Record<string, unknown>;
    expect(stored).toMatchObject({ title: "Odd", snippet: "let x = 1;", data: { a: [1, 2] }, spot: [-0.1276, 51.5072], topicName: "News" });
    expect(JSON.stringify(stored.replies)).toContain(reply);
  });
});

test.describe("review and save", () => {
  test("a move into a collapsible is layout only; into a group is removed and added", async ({ page, admin }) => {
    const slug = await made(admin, [
      { name: "title", type: "text", label: "Title" },
      { name: "subtitle", type: "text", label: "Subtitle" },
      { type: "collapsible", label: "Extra", fields: [{ name: "note", type: "text", label: "Note" }] },
      { name: "seo", type: "group", label: "SEO", fields: [{ name: "headline", type: "text", label: "Headline" }] },
    ]);
    const kept = await doc(admin, slug, { title: "Moved", subtitle: "Stays" });
    await signIn(page, "admin");
    await open(page, slug);

    await page.getByRole("button", { name: "More: Subtitle" }).click();
    await page.getByRole("button", { name: "Move to…" }).click();
    const move = page.getByRole("dialog", { name: "Move to…" });
    await move.getByRole("region", { name: "Extra" }).getByRole("button").first().click();
    let box = await review(page);
    expect(await said(box)).toEqual(["Moves fields around the edit screen."]);
    await box.getByRole("button", { name: "Save changes" }).click();
    await expect(page.getByRole("main").getByText("Saved. Notes now has 4 fields.")).toBeVisible();
    // Same data level: the value didn't move.
    expect(await read(admin, slug, kept)).toMatchObject({ subtitle: "Stays" });

    await page.getByRole("button", { name: "More: Subtitle" }).click();
    await page.getByRole("button", { name: "Move to…" }).click();
    await move.getByRole("region", { name: "SEO" }).getByRole("button").first().click();
    await expect(move.getByText("Subtitle will start empty in SEO. What's in it now is removed when you save.")).toBeVisible();
    await move.getByRole("button", { name: "Move anyway" }).click();
    box = await review(page);
    expect(await said(box)).toEqual(["Subtitle is removed. 1 of 1 notes has one; it's deleted from it.", "Adds SEO › Subtitle (Text)."]);
    await box.getByRole("button", { name: "Delete Subtitle from 1 note and save" }).click();
    await expect(page.getByRole("main").getByText("Saved. Notes now has 3 fields.")).toBeVisible();
    const stored = await read(admin, slug, kept);
    expect(stored).not.toHaveProperty("subtitle");
    expect(stored.seo ?? {}).not.toHaveProperty("subtitle");
  });

  test("removed with values, required added, drafts on — each sentence with its counts", async ({ page, admin }) => {
    const slug = await made(admin, [
      { name: "title", type: "text", label: "Title" },
      { name: "excerpt", type: "text", label: "Excerpt" },
      { name: "subtitle", type: "text", label: "Subtitle" },
    ]);
    const [a, b, c] = [uniqueTitle("A"), uniqueTitle("B"), uniqueTitle("C")];
    const ids = [
      await doc(admin, slug, { title: a, excerpt: "one", subtitle: "has one" }),
      await doc(admin, slug, { title: b, excerpt: "two" }),
      await doc(admin, slug, { title: c }),
    ];
    await signIn(page, "admin");
    await open(page, slug);
    await page.getByRole("button", { name: "More: Excerpt" }).click();
    await page.getByRole("button", { name: "Delete" }).click();
    await row(page, "Subtitle").click();
    await rowBox(page, "Subtitle").getByRole("checkbox", { name: "Required", exact: true }).check();
    await page.getByRole("navigation", { name: "Edit fields" }).getByRole("link", { name: "Settings" }).click();
    await page.getByRole("checkbox", { name: "Drafts: save work before it's published" }).check();

    const box = await review(page);
    await expect(box.getByRole("heading", { name: "These changes touch content that's already written:" })).toBeVisible();
    await expect(box.getByRole("heading", { name: "These don't touch content:" })).toBeVisible();
    expect(await said(box)).toEqual([
      "Excerpt is removed. 2 of 3 notes have one; it's deleted from them.",
      expect.stringMatching(/^Subtitle's rules change\. 2 notes don't meet them:\s/),
      "Turns on drafts. Each note's draft starts as what's published.",
      // From no history to the server's default of kept versions.
      "Changes how many old versions each note keeps.",
    ]);
    // The two without a subtitle, by title, each opening its edit screen.
    const examples = box.locator(".examples a");
    await expect(examples).toHaveText([b, c].sort());
    await expect(box.getByRole("link", { name: b })).toHaveAttribute("href", `/admin/collections/${slug}/${ids[1]}/`);
    await box.getByRole("button", { name: "Delete Excerpt from 2 notes and save" }).click();
    await expect(page.getByRole("main").getByText("Saved. Notes now has 2 fields.")).toBeVisible();
    await expectAccessible(page);

    const schema = await schemaOf(admin, slug);
    expect(schema.fields.map((f) => f.name)).toEqual(["title", "subtitle"]);
    expect(schema.fields[1].required).toBe(true);
    expect(schema.versions).toMatchObject({ drafts: true });
    for (const i of ids) expect(await read(admin, slug, i)).not.toHaveProperty("excerpt");
  });

  test("unique with duplicates is refused with the duplicates sentence", async ({ page, admin }) => {
    const slug = await made(admin, [
      { name: "title", type: "text", label: "Title" },
      { name: "code", type: "text", label: "Code" },
    ]);
    for (const code of ["A1", "A1", "B2"]) await doc(admin, slug, { title: uniqueTitle(), code });
    await signIn(page, "admin");
    await open(page, slug);
    await row(page, "Code").click();
    await rowBox(page, "Code").getByRole("checkbox", { name: "No two items may share this value" }).check();
    const saves: string[] = [];
    page.on("request", (r) => {
      if (r.method() === "PUT" && r.url().includes(`/api/admin/collections/${slug}`)) saves.push(r.url());
    });
    const box = await review(page);
    // The review says why it can't be saved, and offers no save to be refused.
    await expect(box.getByText("Code can't be unique yet: some notes share a value. Change them first.")).toBeVisible();
    await expect(box.getByRole("link", { name: "See them in the list, sorted by Code" })).toHaveAttribute("href", `/admin/collections/${slug}/?sort=code`);
    await expect(box.getByRole("button")).toHaveCount(1);
    await expect(box.getByRole("button", { name: "Back to editing" })).toBeFocused();
    await box.getByRole("button", { name: "Back to editing" }).click();
    await expect(reviewButton(page)).toBeEnabled();
    expect(saves).toEqual([]);
    expect((await schemaOf(admin, slug)).fields[1]).not.toHaveProperty("unique");
  });

  test("drafts off with a pending draft is refused", async ({ page, admin }) => {
    const slug = await made(admin, [{ name: "title", type: "text", label: "Title" }], { versions: { drafts: true } });
    // Never published, so its draft is pending.
    await doc(admin, slug, { title: uniqueTitle() });
    await signIn(page, "admin");
    await open(page, slug, "settings");
    await page.getByRole("checkbox", { name: "Drafts: save work before it's published" }).uncheck();
    const box = await review(page);
    expect(await said(box)).toEqual(["Turns off drafts."]);
    await box.getByRole("button", { name: "Save changes" }).click();
    await expect(box.getByRole("alert")).toHaveText(/Drafts can't be turned off while notes have unpublished changes\. Publish or discard them first\./);
    await expectAccessible(page);
    expect((await schemaOf(admin, slug)).versions).toMatchObject({ drafts: true });
  });

  test("a retarget counts the links it clears", async ({ page, admin }) => {
    const tags = { singular: `Tag ${id()}`, plural: `Tags ${id()}` };
    const pins = { singular: `Pin ${id()}`, plural: `Pins ${id()}` };
    const tagSlug = await made(admin, [{ name: "name", type: "text", label: "Name" }], {}, tags);
    await made(admin, [{ name: "name", type: "text", label: "Name" }], {}, pins);
    const slug = await made(admin, [
      { name: "title", type: "text", label: "Title" },
      { name: "topic", type: "relationship", label: "Topic", relationTo: tagSlug },
    ]);
    const tag = await doc(admin, tagSlug, { name: "News" });
    const ids = [await doc(admin, slug, { title: uniqueTitle(), topic: tag }), await doc(admin, slug, { title: uniqueTitle(), topic: tag }), await doc(admin, slug, { title: uniqueTitle() })];
    await signIn(page, "admin");
    await open(page, slug);
    await row(page, "Topic").click();
    const links = rowBox(page, "Topic").getByRole("group", { name: "Links to" });
    await links.getByRole("checkbox", { name: pins.plural, exact: true }).check();
    await links.getByRole("checkbox", { name: tags.plural, exact: true }).uncheck();
    const box = await review(page);
    expect(await said(box)).toEqual([`Topic now links to ${pins.plural}. 2 notes lose a link that no longer fits.`]);
    await box.getByRole("button", { name: "Clear Topic links in 2 notes and save" }).click();
    await expect(page.getByRole("main").getByText("Saved. Notes now has 2 fields.")).toBeVisible();
    for (const i of ids) expect((await read(admin, slug, i)).topic ?? null).toBeNull();
  });

  test("a shared block change lists two content types", async ({ page, admin }) => {
    const block = `blk_${id()}`;
    const res = await admin.post("/api/admin/collections", {
      data: { slug: block, kind: "block", labels: { singular: "Quote", plural: "Quotes" }, fields: [{ name: "text", type: "text", label: "Text" }, { name: "by", type: "text", label: "By" }] },
    });
    expect(res.status(), await res.text()).toBe(201);
    const layout = { name: "layout", type: "blocks", label: "Layout", blocks: [{ blockRef: block }] };
    const plural = [`Pages ${id()}`, `Posts ${id()}`];
    const notes = await made(admin, [{ name: "title", type: "text", label: "Title" }, layout], {}, { singular: "Page", plural: plural[0] });
    const memos = await made(admin, [{ name: "title", type: "text", label: "Title" }, layout], {}, { singular: "Post", plural: plural[1] });
    await doc(admin, notes, { title: "One", layout: [{ blockType: block, text: "Hi", by: "Ada" }] });
    await doc(admin, notes, { title: "Two", layout: [{ blockType: block, text: "Yo" }] });
    await doc(admin, memos, { title: "Three", layout: [{ blockType: block, text: "Hey", by: "Bo" }] });
    await signIn(page, "admin");
    await open(page, block);
    await page.getByRole("button", { name: "More: By" }).click();
    await page.getByRole("button", { name: "Delete" }).click();
    const box = await review(page);
    await expect(box.getByRole("heading", { name: `In ${plural[0]}:` })).toBeVisible();
    await expect(box.getByRole("heading", { name: `In ${plural[1]}:` })).toBeVisible();
    // Each content type it reaches, with its own counts.
    const [pages, posts] = plural.map((p) => p.toLowerCase());
    expect(await said(box)).toEqual([
      `Layout › Quote › By is removed. 1 of 2 ${pages} has one; it's deleted from it.`,
      `Layout › Quote › By is removed. 1 of 1 ${posts} has one; it's deleted from it.`,
    ]);
    await box.getByRole("button", { name: "Delete Layout › Quote › By from 1 page and save" }).click();
    await expect(page.getByRole("main").getByText("Saved. Quote now has 1 field.")).toBeVisible();
    for (const slug of [notes, memos]) {
      const { docs } = (await (await admin.get(`/api/${slug}?depth=0`)).json()) as { docs: { layout: Record<string, unknown>[] }[] };
      expect(docs).toHaveLength(slug === notes ? 2 : 1);
      for (const d of docs) expect(d.layout[0]).not.toHaveProperty("by");
    }
  });

  test("a long review scrolls in a box of its own, by keyboard too, with its buttons in view", async ({ page, admin }) => {
    const many = Array.from({ length: 24 }, (_, i) => ({ name: `f${i + 1}`, type: "text", label: `Field ${i + 1}` }));
    const slug = await made(admin, [{ name: "title", type: "text", label: "Title" }, ...many]);
    await doc(admin, slug, { title: "Full", ...Object.fromEntries(many.map((f) => [f.name, "x"])) });
    await signIn(page, "admin");
    await open(page, slug);
    for (const f of many) {
      await page.getByRole("button", { name: `More: ${f.label}`, exact: true }).click();
      await page.getByRole("button", { name: "Delete" }).click();
    }
    for (const size of [
      { width: 1280, height: 720 },
      { width: 320, height: 720 },
    ]) {
      await page.setViewportSize(size);
      const box = await review(page);
      const back = box.getByRole("button", { name: "Back to editing" });
      await expect(back).toBeInViewport({ ratio: 1 });
      await expect(box.getByRole("button", { name: "Delete Field 1 from 1 note and save" })).toBeInViewport({ ratio: 1 });
      // The lines scroll, and a keyboard reaches them: Shift+Tab from Back, then End.
      const lines = box.getByRole("region", { name: "What this changes" });
      await expect(lines.getByText("Field 24 is removed.", { exact: false })).not.toBeInViewport();
      await back.focus();
      await page.keyboard.press("Shift+Tab");
      await expect(lines).toBeFocused();
      expect(await lines.evaluate((e) => getComputedStyle(e).outlineStyle)).toBe("solid");
      await page.keyboard.press("End");
      await expect(lines.getByText("Field 24 is removed.", { exact: false })).toBeInViewport();
      await back.click();
      await expect(box).toBeHidden();
    }
  });

  test("users gets a Bio field; name can't be removed", async ({ page }) => {
    // Its own install: the shared one's users schema is everyone's.
    const own = await ownInstall();
    let api: APIRequestContext | undefined;
    try {
      const made = await page.request.post(`${own.base}/api/setup`, { data: { ...ADMIN, password: PASSWORD, token: own.setupToken }, headers: { origin: own.base } });
      expect(made.status()).toBe(201);
      api = await apiAs(ADMIN.email, PASSWORD, own.base);
      await signIn(page, { email: ADMIN.email }, own.base);
      await page.goto(`${own.base}/admin/content-types/edit/users/?tab=fields`);
      await expect(page.getByRole("heading", { level: 1, name: "Users › Edit fields" })).toBeVisible();
      await page.getByRole("button", { name: "More: Name" }).click();
      await expect(page.getByRole("button", { name: "Duplicate" })).toBeVisible();
      await expect(page.getByRole("button", { name: "Delete" })).toHaveCount(0);
      await expect(page.getByRole("button", { name: "Move to…" })).toHaveCount(0);
      await page.keyboard.press("Escape");
      await add(page, "Paragraph text", "Bio");
      const box = await review(page);
      expect(await said(box)).toEqual(["Adds Bio (Paragraph text)."]);
      await box.getByRole("button", { name: "Save changes" }).click();
      await expect(page.getByRole("main").getByText(/^Saved\. Users now has \d+ fields\.$/)).toBeVisible();
      const me = (await (await api.get("/api/auth/me")).json()) as { id: string };
      const patched = await api.patch(`/api/users/${me.id}`, { data: { bio: "Writes things." } });
      expect(patched.status(), await patched.text()).toBe(200);
      expect(((await (await api.get(`/api/users/${me.id}`)).json()) as { bio: string }).bio).toBe("Writes things.");
      // The server refuses it too.
      const entry = (await (await api.get("/api/admin/collections/users")).json()) as { schema: { fields: { name?: string }[] } };
      const without = { ...entry.schema, fields: entry.schema.fields.filter((f) => f.name !== "name") };
      expect((await api.put("/api/admin/collections/users", { data: { schema: without, confirm: true } })).status()).toBe(422);
    } finally {
      await api?.dispose();
      await own.stop();
    }
  });

  test("markup-like labels render as text in the builder and the review", async ({ page }) => {
    // Its own install, so these show in a sidebar no other test reads.
    const own = await ownInstall();
    let api: APIRequestContext | undefined;
    try {
      const made = await page.request.post(`${own.base}/api/setup`, { data: { ...ADMIN, password: PASSWORD, token: own.setupToken }, headers: { origin: own.base } });
      expect(made.status()).toBe(201);
      api = await apiAs(ADMIN.email, PASSWORD, own.base);
      const MARK = "<img src=x onerror=alert(1)>";
      const LONG = "w".repeat(300);
      const res = await api.post("/api/admin/collections", {
        data: {
          slug: "marked",
          labels: { singular: MARK, plural: MARK },
          fields: [
            { name: "title", type: "text", label: MARK },
            { name: "long", type: "text", label: LONG },
            { name: "kind", type: "select", label: "Kind", options: [{ label: MARK, value: "x" }, { label: LONG, value: "y" }] },
          ],
        },
      });
      expect(res.status(), await res.text()).toBe(201);
      expect((await api.post("/api/admin/collections", { data: { slug: "longest", labels: { singular: LONG, plural: LONG }, fields: [{ name: "title", type: "text" }] } })).status()).toBe(201);
      const marked = await doc(api, "marked", { title: "Marked up", long: "long", kind: "x" });
      // The page, and the review dialog: a modal sits in the top layer, so its overflow never
      // widens the page and is measured on the dialog itself.
      const fits = () => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);
      const boxFits = () => dialog(page).evaluate((e) => e.scrollWidth <= e.clientWidth);

      await signIn(page, { email: ADMIN.email }, own.base);
      await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: MARK, exact: true })).toBeVisible();
      await expect(page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: LONG, exact: true })).toBeVisible();
      await page.setViewportSize({ width: 320, height: 720 });
      expect(await fits()).toBe(true);
      await page.goto(`${own.base}/admin/content-types/`);
      const types = page.getByRole("region", { name: "Content types" });
      await expect(types.getByRole("rowheader", { name: MARK, exact: true })).toBeVisible();
      await expect(types.getByRole("rowheader", { name: LONG, exact: true })).toBeVisible();
      expect(await fits()).toBe(true);

      // The document's edit screen, and the list's filter, whose field picker lists the labels.
      await page.goto(`${own.base}/admin/collections/marked/${marked}/`);
      await expect(page.getByRole("textbox", { name: LONG })).toHaveValue("long");
      expect(await fits()).toBe(true);
      await page.goto(`${own.base}/admin/collections/marked/`);
      await page.getByRole("button", { name: "Filter", exact: true }).click();
      const filter = page.getByRole("group", { name: "Filter 1", exact: true }).getByLabel("Field");
      await filter.selectOption({ label: LONG });
      await expect(filter.getByRole("option", { name: MARK, exact: true })).toHaveCount(1);
      expect(await fits()).toBe(true);

      // A type named by one long word: the review's title.
      await page.goto(`${own.base}/admin/content-types/edit/longest/?tab=fields`);
      await add(page, "Text", "Extra");
      // Under 960 px the view sits under the list, and drawing the new field there brings it
      // into sight by moving the page: done before [Review and save] is clicked, not during it.
      await expect(page.getByRole("region", { name: /^Editor view: / }).getByRole("button", { name: "Edit field Extra" })).toBeVisible();
      let box = await review(page);
      await expect(box.getByRole("heading", { level: 2 })).toHaveText(`Review changes to ${LONG}`);
      expect(await boxFits()).toBe(true);
      await box.getByRole("button", { name: "Save changes" }).click();
      await expect(page.getByRole("button", { name: "No changes" })).toBeDisabled();

      await page.goto(`${own.base}/admin/content-types/edit/marked/?tab=fields`);
      await expect(row(page, MARK)).toBeVisible();
      await expect(row(page, LONG)).toBeVisible();
      await row(page, "Kind").click();
      await expect(rowBox(page, "Kind").getByRole("textbox", { name: "Label Row 1" })).toHaveValue(MARK);
      expect(await fits()).toBe(true);

      // The long label alone: the button names it.
      await page.getByRole("button", { name: `More: ${LONG}` }).click();
      await page.getByRole("button", { name: "Delete" }).click();
      box = await review(page);
      expect(await said(box)).toEqual([`${LONG} is removed. 1 of 1 ${MARK} has one; it's deleted from it.`]);
      await expect(box.getByRole("button", { name: `Delete ${LONG} from 1 ${MARK} and save` })).toBeVisible();
      expect(await boxFits()).toBe(true);
      expect(await fits()).toBe(true);
      await box.getByRole("button", { name: "Back to editing" }).click();

      await page.getByRole("button", { name: `More: ${MARK}` }).click();
      await page.getByRole("button", { name: "Delete" }).click();
      box = await review(page);
      expect(await said(box)).toEqual([`${MARK} is removed. 1 of 1 ${MARK} has one; it's deleted from it.`, `${LONG} is removed. 1 of 1 ${MARK} has one; it's deleted from it.`]);
      await expect(box.getByRole("button", { name: `Delete ${MARK} from 1 ${MARK} and save` })).toBeVisible();
      // Text, never markup: nothing became an image (the CSP fixture would catch a script).
      await expect(page.locator("main img, [role=dialog] img")).toHaveCount(0);
      expect(await boxFits()).toBe(true);
      expect(await fits()).toBe(true);
    } finally {
      await api?.dispose();
      await own.stop();
    }
  });

  test("stale: the second context's review lists the first's field as a removal", async ({ page, admin, newContext }) => {
    const slug = await made(admin, [{ name: "title", type: "text", label: "Title" }]);
    const only = await doc(admin, slug, { title: "Only" });
    const other = await (await newContext()).newPage();
    await signIn(page, "admin");
    await signIn(other, "admin");
    await open(page, slug);
    await open(other, slug);

    await add(page, "Number", "Rating");
    const first = await review(page);
    await first.getByRole("button", { name: "Save changes" }).click();
    await expect(page.getByRole("main").getByText("Saved. Notes now has 2 fields.")).toBeVisible();
    // A value in their new field, so the removal has something to count.
    expect((await admin.patch(`/api/${slug}/${only}`, { data: { rating: 5 } })).status()).toBe(200);

    await add(other, "Text", "Summary");
    await reviewButton(other).click();
    const box = dialog(other);
    await expect(box.getByText("Someone changed Notes since you opened it: added Rating.")).toBeVisible();
    await expect(box.getByRole("button", { name: "Review mine against theirs" })).toBeFocused();
    await expectAccessible(other);
    await box.getByRole("button", { name: "Review mine against theirs" }).click();
    await expect(box.getByRole("heading", { level: 3 }).first()).toBeVisible();
    // Theirs is the baseline now, so their field shows as what this save would remove.
    expect(await said(box)).toEqual(["Rating is removed. 1 of 1 notes has one; it's deleted from it.", "Adds Summary (Text)."]);
    await expectAccessible(other);
    await box.getByRole("button", { name: "Delete Rating from 1 note and save" }).click();
    await expect(other.getByRole("main").getByText("Saved. Notes now has 2 fields.")).toBeVisible();
    expect((await schemaOf(admin, slug)).fields.map((f) => f.name)).toEqual(["title", "summary"]);
  });

  test("a lost answer to a save is checked against the server", async ({ page, admin }) => {
    const slug = await made(admin, [{ name: "title", type: "text", label: "Title" }]);
    await signIn(page, "admin");
    await open(page, slug);
    await add(page, "Text", "Subtitle");
    const entry = `**/api/admin/collections/${slug}`;

    // The save never reaches the server: nothing is saved, it says so, and the draft stays.
    await page.route(entry, (r) => (r.request().method() === "PUT" ? r.abort() : r.fallback()));
    let box = await review(page);
    await box.getByRole("button", { name: "Save changes" }).click();
    await expect(box.getByRole("alert")).toContainText("The server didn't answer. Check your connection, then try again.");
    await expectAccessible(page);
    expect((await schemaOf(admin, slug)).fields.map((f) => f.name)).toEqual(["title"]);
    await box.getByRole("button", { name: "Back to editing" }).click();
    await expect(reviewButton(page)).toBeEnabled();
    await expect(row(page, "Subtitle")).toBeVisible();
    await page.unroute(entry);

    // The save lands, but its answer is lost on the way back: the stored schema says it's saved.
    let landed = 0;
    await page.route(entry, async (r) => {
      if (r.request().method() !== "PUT") return r.fallback();
      landed = (await r.fetch()).status();
      await r.abort();
    });
    box = await review(page);
    await box.getByRole("button", { name: "Save changes" }).click();
    await expect(page.getByRole("main").getByText("Saved. Notes now has 2 fields.")).toBeVisible();
    expect(landed).toBe(200);
    await expect(page.getByRole("button", { name: "No changes" })).toBeDisabled();
    expect((await schemaOf(admin, slug)).fields.map((f) => f.name)).toEqual(["title", "subtitle"]);
    await page.unrouteAll({ behavior: "ignoreErrors" });
  });
});

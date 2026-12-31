import type { APIRequestContext, Locator, Page } from "@playwright/test";
import { expect, expectAccessible, signIn, tab, test, uniqueTitle } from "./fixtures.ts";
import { bigPng, pics, stored } from "./media.ts";

type Doc = { id: string } & Record<string, unknown>;

async function make(api: APIRequestContext, slug: string, data: Record<string, unknown>): Promise<Doc> {
  const res = await api.post(`/api/${slug}`, { data });
  expect(res.status(), await res.text()).toBe(201);
  return (await res.json()) as Doc;
}

/** A collection of its own, hidden from the sidebar, with a topic link, a number, a field
 * only an Admin reads, and these documents in it, oldest first. Returns its list's address
 * and the topics made for it. */
async function notes(admin: APIRequestContext, docs: { title: string; topic?: 0 | 1 | 2; views?: number; rank?: number }[], admin_: Record<string, unknown> = {}) {
  const slug = `filt_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
  const res = await admin.post("/api/admin/collections", {
    data: {
      slug,
      labels: { singular: "Note", plural: "Notes" },
      admin: { hidden: true, ...admin_ },
      fields: [
        { name: "title", type: "text", required: true },
        { name: "topic", type: "relationship", relationTo: "topics" },
        { name: "views", type: "number" },
        { name: "internal", type: "text", access: { read: { role: "admin" } } },
        { name: "rank", type: "number" },
      ],
    },
  });
  expect(res.status(), await res.text()).toBe(201);
  const topics = await Promise.all([0, 1, 2].map(() => make(admin, "topics", { name: uniqueTitle("Topic") })));
  for (const d of docs) await make(admin, slug, { title: d.title, views: d.views, rank: d.rank, topic: d.topic === undefined ? undefined : topics[d.topic].id });
  return { list: `/admin/collections/${slug}/`, slug, topics: topics.map((t) => ({ id: t.id, name: t.name as string })) };
}

const titles = (page: Page) => page.locator("tbody .name");
const toggle = (page: Page) => page.getByRole("button", { name: "Filter", exact: true });
const row = (page: Page, n: number) => page.getByRole("group", { name: `Filter ${n}`, exact: true });
const chip = (page: Page, text: string | RegExp) => page.getByRole("button", { name: typeof text === "string" ? `Remove filter: ${text}` : text });
const apply = (page: Page) => page.getByRole("button", { name: "Apply filters" });
// The browser's own date, as the date box reads it: a UTC date is a day ahead in the evening west of UTC.
const iso = (days: number) => {
  const d = new Date(Date.now() + days * 86_400_000);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
};

async function pick(page: Page, box: Locator, name: string) {
  await box.fill(name.split(" ")[1]);
  await page.getByRole("listbox").getByRole("option", { name, exact: true }).click();
}

test.describe("list filters", { tag: "@cross" }, () => {
  test("filter by topic relationship and updated after a date, then clear", async ({ page, admin }) => {
    const { list, topics } = await notes(admin, [
      { title: "Alpha", topic: 0 },
      { title: "Beta", topic: 1 },
      { title: "Gamma", topic: 0 },
    ]);
    await signIn(page, "editor");
    await page.goto(list);
    await expect(titles(page)).toHaveText(["Gamma", "Beta", "Alpha"]);

    await toggle(page).click();
    await expect(toggle(page)).toHaveAttribute("aria-expanded", "true");
    await row(page, 1).getByLabel("Field").selectOption({ label: "Topic" });
    await row(page, 1).getByLabel("Condition").selectOption({ label: "is" });
    await pick(page, row(page, 1).getByRole("combobox", { name: "Value" }), topics[0].name);
    await page.getByRole("button", { name: "Add filter" }).click();
    await row(page, 2).getByLabel("Field").selectOption({ label: "Updated" });
    await row(page, 2).getByLabel("Condition").selectOption({ label: "is after" });
    await row(page, 2).getByLabel("Date").fill(iso(-1));
    await expectAccessible(page);
    await apply(page).click();

    await expect(titles(page)).toHaveText(["Gamma", "Alpha"]);
    await expect(chip(page, `Topic is ${topics[0].name}`)).toBeVisible();
    await expect(chip(page, /^Remove filter: Updated is after /)).toBeVisible();
    await expect(page.getByRole("status").filter({ hasText: "2 items" })).toBeAttached();
    await expect(toggle(page)).toBeFocused();
    await expect(page).toHaveURL(/[?&]where=/);
    await expectAccessible(page);

    // The address holds them: a reload keeps them, titles and all.
    await page.reload();
    await expect(chip(page, `Topic is ${topics[0].name}`)).toBeVisible();
    await expect(titles(page)).toHaveText(["Gamma", "Alpha"]);

    // One chip goes, and focus moves to the next control rather than the page.
    await chip(page, `Topic is ${topics[0].name}`).click();
    await expect(titles(page)).toHaveText(["Gamma", "Beta", "Alpha"]);
    await expect(chip(page, `Topic is ${topics[0].name}`)).toHaveCount(0);
    await expect(chip(page, /^Remove filter: Updated is after /)).toBeFocused();
    // Back brings it back.
    await page.goBack();
    await expect(chip(page, `Topic is ${topics[0].name}`)).toBeVisible();
    await expect(titles(page)).toHaveText(["Gamma", "Alpha"]);
    await page.goForward();
    await expect(titles(page)).toHaveText(["Gamma", "Beta", "Alpha"]);

    await page.getByRole("button", { name: "Clear filters" }).click();
    await expect(page.getByRole("button", { name: /^Remove filter/ })).toHaveCount(0);
    await expect(page).not.toHaveURL(/where=/);
  });

  test("by keyboard alone: open, fill, apply, remove", async ({ page, admin }) => {
    const { list } = await notes(admin, [
      { title: "Low", views: 1 },
      { title: "High", views: 50 },
    ]);
    await signIn(page, "editor");
    await page.goto(list);
    await toggle(page).focus();
    await page.keyboard.press("Enter");
    await expect(row(page, 1).getByLabel("Field")).toBeFocused();
    await row(page, 1).getByLabel("Field").selectOption({ label: "Views" });
    await tab(page);
    await expect(row(page, 1).getByLabel("Condition")).toBeFocused();
    await row(page, 1).getByLabel("Condition").selectOption({ label: "is more than" });
    await tab(page);
    await expect(row(page, 1).getByLabel("Value")).toBeFocused();
    await page.keyboard.type("10");
    await page.keyboard.press("Enter");
    await expect(titles(page)).toHaveText(["High"]);
    await expect(toggle(page)).toBeFocused();
    await tab(page);
    await expect(chip(page, "Views is more than 10")).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(titles(page)).toHaveText(["High", "Low"]);
    // With the last chip gone, focus goes back to the Filter button.
    await expect(toggle(page)).toBeFocused();
  });

  // The rows stack by their own box's width (36rem), not the window's: across at 900 and 700
  // px, where the box is wider than 576 px, stacked at 500.
  for (const [width, across] of [
    [900, true],
    [700, true],
    [500, false],
  ] as const)
    test(`at ${width} px a filter row ${across ? "reads across" : "stacks"}, and passes axe`, async ({ page, admin }) => {
      const { list } = await notes(admin, [{ title: "Alpha" }]);
      await page.setViewportSize({ width, height: 800 });
      await signIn(page, "editor");
      await page.goto(list);
      await toggle(page).click();
      const [field, condition] = [row(page, 1).getByLabel("Field"), row(page, 1).getByLabel("Condition")];
      await expect(condition).toBeVisible();
      const box = await page.locator(".filters").first().evaluate((e) => e.clientWidth);
      if (width === 700) expect(box > 576 && box <= 720, `the filters box is ${box} px`).toBe(true);
      const [a, b] = [(await field.boundingBox())!, (await condition.boundingBox())!];
      if (across) {
        expect(Math.abs(a.y - b.y)).toBeLessThan(2);
        expect(b.x).toBeGreaterThan(a.x + a.width);
      } else expect(b.y).toBeGreaterThanOrEqual(a.y + a.height);
      await expectAccessible(page);
    });

  test("filters keep the search, go back to page 1, and Escape closes the builder", async ({ page, admin }) => {
    const { list } = await notes(
      admin,
      [
        { title: "Apple one", views: 1 },
        { title: "Apple two", views: 2 },
        { title: "Apple three", views: 3 },
        { title: "Pear", views: 4 },
      ],
      { pagination: { defaultLimit: 2, limits: [2, 5] } },
    );
    await signIn(page, "editor");
    await page.goto(`${list}?search=Apple&page=2`);
    await expect(titles(page)).toHaveText(["Apple one"]);
    await toggle(page).click();
    await row(page, 1).getByLabel("Field").selectOption({ label: "Views" });
    await row(page, 1).getByLabel("Condition").selectOption({ label: "is more than" });
    await row(page, 1).getByLabel("Value").fill("1");
    await apply(page).click();
    await expect(page).toHaveURL(/[?&]search=Apple\b/);
    await expect(page).not.toHaveURL(/[?&]page=/);
    await expect(titles(page)).toHaveText(["Apple three", "Apple two"]);

    await toggle(page).click();
    await page.keyboard.press("Escape");
    await expect(row(page, 1)).toHaveCount(0);
    await expect(toggle(page)).toBeFocused();
    await expect(toggle(page)).toHaveAttribute("aria-expanded", "false");
  });

  test("a stale filter in the address is dropped with a note; a field they can't read isn't offered", async ({ page, admin }) => {
    const { list } = await notes(admin, [
      { title: "Low", views: 1 },
      { title: "High", views: 50 },
    ]);
    await signIn(page, "editor");
    const where = { and: [{ views: { gt: 10 } }, { internal: { equals: "x" } }, { gone: { equals: "x" } }, { views: { lt: "lots" } }] };
    await page.goto(`${list}?where=${encodeURIComponent(JSON.stringify(where))}`);
    await expect(page.getByRole("main").getByText("Some filters in the address couldn’t be used, so they were left out.")).toBeVisible();
    await expect(titles(page)).toHaveText(["High"]);
    await expect(chip(page, "Views is more than 10")).toBeVisible();
    await expect(page.getByRole("button", { name: /^Remove filter/ })).toHaveCount(1);
    expect(decodeURIComponent(page.url())).not.toContain("internal");

    await toggle(page).click();
    const options = await row(page, 1).getByLabel("Field").locator("option").allTextContents();
    expect(options).toContain("Views");
    expect(options).not.toContain("Internal");
    await expectAccessible(page);
  });

  test("an empty result names its filters and offers Clear filters", async ({ page, admin }) => {
    const { list } = await notes(admin, [{ title: "Only", views: 5 }]);
    await signIn(page, "editor");
    const where = { and: [{ updatedAt: { gt: `${iso(2)}T00:00:00.000Z` } }, { views: { exists: true } }] };
    await page.goto(`${list}?where=${encodeURIComponent(JSON.stringify(where))}`);
    const empty = page.locator(".empty");
    await expect(empty.getByText("No notes match.")).toBeVisible();
    await expect(empty.getByText(/^Filtered by Updated is after .+ and Views is set\.$/)).toBeVisible();
    await expectAccessible(page);
    await empty.getByRole("link", { name: "Clear filters" }).click();
    await expect(titles(page)).toHaveText(["Only"]);
  });

  test("Updated is after today leaves today out; after yesterday keeps it", async ({ page, admin }) => {
    const { list } = await notes(admin, [{ title: "Today" }]);
    await signIn(page, "editor");
    await page.goto(list);
    // The browser's own day, as the date input means it.
    const day = (offset: number) =>
      page.evaluate((o) => {
        const d = new Date();
        d.setDate(d.getDate() + o);
        return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
      }, offset);
    for (const [offset, shown] of [[0, []], [-1, ["Today"]]] as const) {
      // Reopened, the row keeps Updated; WebKit had a time input it judged invalid then.
      await toggle(page).click();
      await row(page, 1).getByLabel("Field").selectOption({ label: "Updated" });
      await row(page, 1).getByLabel("Condition").selectOption({ label: "is after" });
      await row(page, 1).getByLabel("Date").fill(await day(offset));
      await apply(page).click();
      if (shown.length) await expect(titles(page)).toHaveText([...shown]);
      else await expect(page.locator(".empty").getByText("No notes match.")).toBeVisible();
    }
  });

  test("a filter the server refuses is dropped with the note, the others kept", async ({ page, admin }) => {
    // Rank isn't a column, so the list still reads once it's gone.
    const columns = { defaultColumns: ["title", "views"] };
    const { list, slug } = await notes(
      admin,
      [
        { title: "Low", rank: 1 },
        { title: "High", rank: 50, topic: 0 },
      ],
      columns,
    );
    await signIn(page, "editor");
    await page.goto(list);
    // The page has read the schema with rank in it before the server drops rank.
    await expect(titles(page)).toHaveCount(2);
    // The schema the page read still has rank; the server's no longer does.
    const res = await admin.put(`/api/admin/collections/${slug}`, {
      data: { confirm: true, schema: { slug, labels: { singular: "Note", plural: "Notes" }, admin: { hidden: true, ...columns }, fields: [
        { name: "title", type: "text", required: true },
        { name: "topic", type: "relationship", relationTo: "topics" },
        { name: "views", type: "number" },
        { name: "internal", type: "text", access: { read: { role: "admin" } } },
      ] } },
    });
    expect(res.status(), await res.text()).toBe(200);
    await toggle(page).click();
    await row(page, 1).getByLabel("Field").selectOption({ label: "Topic" });
    await row(page, 1).getByLabel("Condition").selectOption({ label: "is set" });
    await page.getByRole("button", { name: "Add filter" }).click();
    await row(page, 2).getByLabel("Field").selectOption({ label: "Rank" });
    await row(page, 2).getByLabel("Condition").selectOption({ label: "is more than" });
    await row(page, 2).getByLabel("Value").fill("10");
    await apply(page).click();
    await expect(page.getByRole("main").getByText("Some filters in the address couldn’t be used, so they were left out.")).toBeVisible();
    await expect(chip(page, "Topic is set")).toBeVisible();
    await expect(page.getByRole("button", { name: /^Remove filter/ })).toHaveCount(1);
    await expect(titles(page)).toHaveText(["High"]);
  });

  test("is one of with several picks; is not set", async ({ page, admin }) => {
    const { list, topics } = await notes(admin, [
      { title: "A", topic: 0 },
      { title: "B", topic: 1 },
      { title: "C", topic: 2 },
      { title: "None" },
    ]);
    await signIn(page, "editor");
    await page.goto(list);
    await toggle(page).click();
    await row(page, 1).getByLabel("Field").selectOption({ label: "Topic" });
    await row(page, 1).getByLabel("Condition").selectOption({ label: "is one of" });
    const box = row(page, 1).getByRole("combobox", { name: "Value" });
    await pick(page, box, topics[0].name);
    await pick(page, box, topics[1].name);
    await apply(page).click();
    await expect(titles(page)).toHaveText(["B", "A"]);
    await expect(chip(page, `Topic is one of ${topics[0].name}, ${topics[1].name}`)).toBeVisible();

    await toggle(page).click();
    await row(page, 1).getByLabel("Condition").selectOption({ label: "is not set" });
    await apply(page).click();
    await expect(titles(page)).toHaveText(["None"]);
    await expect(chip(page, "Topic is not set")).toBeVisible();
  });

  test("the library: images only, and a size in MB", async ({ page, admin }) => {
    const slug = await pics(admin);
    const small = await stored(admin, slug, "small.png");
    const big = await stored(admin, slug, "big.png", {}, bigPng(600, 600));
    const res = await admin.post(`/api/${slug}?wait=true`, {
      multipart: { file: { name: "menu.pdf", mimeType: "application/pdf", buffer: Buffer.from("%PDF-1.4\n%%EOF\n") }, _data: "{}" },
    });
    expect(res.status(), await res.text()).toBe(201);
    const size = async (id: string) => ((await (await admin.get(`/api/${slug}/${id}?depth=0`)).json()) as { filesize: number }).filesize;
    const [a, b] = [await size(small.id), await size(big.id)];
    expect(b).toBeGreaterThan(a + 2);
    const tiles = page.getByRole("list", { name: "Pictures" }).getByRole("link");

    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await expect(tiles).toHaveCount(3);
    const images = page.getByRole("button", { name: "Images only" });
    await images.click();
    await expect(images).toHaveAttribute("aria-pressed", "true");
    await expect(chip(page, "Type contains “image/”")).toBeVisible();
    await expect(tiles).toHaveCount(2);
    await expect(tiles.filter({ hasText: "menu.pdf" })).toHaveCount(0);

    // Between the two pictures' sizes, typed in MB and sent in bytes.
    const mid = Math.round((a + b) / 2);
    await toggle(page).click();
    await page.getByRole("button", { name: "Add filter" }).click();
    await row(page, 2).getByLabel("Field").selectOption({ label: "Size" });
    await row(page, 2).getByLabel("Condition").selectOption({ label: "is less than" });
    await row(page, 2).getByLabel("Value in MB").fill(String(mid / 1_000_000));
    await expectAccessible(page);
    await apply(page).click();
    await expect(tiles).toHaveCount(1);
    await expect(tiles.filter({ hasText: "small.png" })).toHaveCount(1);
    await expect(page).toHaveURL((u) => decodeURIComponent(u.search).includes(`{"filesize":{"lt":${mid}}}`));

    await images.click();
    await expect(images).toHaveAttribute("aria-pressed", "false");
    await expect(tiles).toHaveCount(2);
    await expectAccessible(page);
  });
});

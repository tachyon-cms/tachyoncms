import type { Locator, Page, Response } from "@playwright/test";
import { ADMIN, PASSWORD, USERS, apiAs, expect, expectAccessible, newUser, ownInstall, shiftTab, signIn, tab, test, uniqueTitle } from "./fixtures.ts";
import { png } from "./media.ts";

// The WordPress test (D23) again, by keyboard alone: no click, hover or other mouse event.
// Focus moves with Tab and the keys a person would press, and every stop it makes is checked
// against the sticky top bar and the publish box (WCAG 2.4.11).

const mac = process.platform === "darwin";
const KEY = mac
  ? { home: "Meta+ArrowLeft", end: "Meta+ArrowRight", docEnd: "Meta+ArrowDown" }
  : { home: "Home", end: "End", docEnd: "Control+End" };

/** Fails when the focused element sits under the sticky top bar or the publish box. Gives how
 * far the page and the sidebar column were scrolled, so a caller can tell the check had
 * something to catch. */
async function expectFocusUncovered(page: Page) {
  const { covered, page: pageY, side } = await page.evaluate(async () => {
    // WebKit scrolls a newly focused element into view a frame later.
    await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
    const scrolled = { page: window.scrollY, side: document.querySelector(".doc-side")?.scrollTop ?? 0 };
    const el = document.activeElement;
    // A modal dialog is drawn above everything, the bar included.
    if (!el || el === document.body || el.closest("dialog")) return { covered: null, ...scrolled };
    const r = el.getBoundingClientRect();
    for (const cover of document.querySelectorAll("header, .box.publish")) {
      if (cover.contains(el) || el.contains(cover)) continue;
      const c = cover.getBoundingClientRect();
      if (r.left < c.right && c.left < r.right && r.top < c.bottom && c.top < r.bottom) {
        const name = el.getAttribute("aria-label") ?? el.textContent?.trim().slice(0, 40) ?? "";
        return {
          covered: `<${el.tagName.toLowerCase()}> "${name}" at y ${Math.round(r.top)} is under <${cover.tagName.toLowerCase()} class="${cover.className}"> (to y ${Math.round(c.bottom)})`,
          ...scrolled,
        };
      }
    }
    return { covered: null, ...scrolled };
  });
  expect(covered, "focus hidden under a sticky element").toBeNull();
  return { page: pageY, side };
}

const focused = (target: Locator) => target.evaluate((el) => el === document.activeElement).catch(() => false);

/** Presses Tab, or Shift+Tab when `target` comes earlier on the page, until `target` has focus,
 * checking each stop on the way. Never round the page's end: without a toolbar of its own to
 * Tab into, Firefox wraps to where focus last was and WebKit stays put. */
async function tabTo(page: Page, target: Locator) {
  await expect(target).toHaveCount(1);
  const back = await target.evaluate((el) => {
    const from = document.activeElement;
    return !!from && from !== document.body && !!(from.compareDocumentPosition(el) & Node.DOCUMENT_POSITION_PRECEDING);
  });
  const stops: string[] = [];
  const most = { page: 0, side: 0 };
  for (let i = 0; i < 200 && !(await focused(target)); i++) {
    await (back ? shiftTab(page) : tab(page));
    const scrolled = await expectFocusUncovered(page);
    most.page = Math.max(most.page, scrolled.page);
    most.side = Math.max(most.side, scrolled.side);
    stops.push(
      await page.evaluate(() => {
        const el = document.activeElement;
        return `${el?.tagName.toLowerCase()} ${el?.getAttribute("aria-label") ?? el?.textContent?.trim().slice(0, 30) ?? ""}`;
      }),
    );
  }
  await expect(target, `stops on the way: ${stops.slice(-20).join(" | ")}`).toBeFocused({ timeout: 1000 });
  return most;
}

/** Presses `key` until `target` has focus: arrows along a toolbar or tab list. */
async function arrowTo(page: Page, target: Locator, key = "ArrowRight") {
  for (let i = 0; i < 30 && !(await focused(target)); i++) await page.keyboard.press(key);
  await expect(target).toBeFocused();
  await expectFocusUncovered(page);
}

/** Activates the focused control, then checks where focus went. */
async function press(page: Page, key = "Enter") {
  await page.keyboard.press(key);
  await expectFocusUncovered(page);
}

test("the WordPress test by keyboard alone, with bulk actions", { tag: "@cross" }, async ({ page }) => {
  test.setTimeout(180_000);
  const own = await ownInstall();
  const base = own.base;
  const sidebar = page.getByRole("navigation", { name: "Main" });
  const go = async (label: string) => {
    await tabTo(page, sidebar.getByRole("link", { name: label, exact: true }));
    await press(page);
  };
  let api: Awaited<ReturnType<typeof apiAs>> | undefined;
  try {
    // Setup, step 1: Enter in the last field sends the form.
    await page.goto(`${base}/admin/`);
    await expect(page).toHaveURL(`${base}/admin/setup/`);
    await tabTo(page, page.getByLabel("Name"));
    await page.keyboard.type(ADMIN.name);
    await tabTo(page, page.getByLabel("Email"));
    await page.keyboard.type(ADMIN.email);
    await tabTo(page, page.getByLabel("Password", { exact: true }));
    await page.keyboard.type(PASSWORD);
    await press(page);

    // Step 2: the Blog starter, picked already.
    await expect(page.getByRole("heading", { name: "Start with" })).toBeFocused();
    await expect(page.getByRole("radio", { name: /^Blog/ })).toBeChecked();
    await tabTo(page, page.getByRole("button", { name: "Finish setup" }));
    await press(page);
    await expect(page.getByRole("list", { name: "Blog starter progress" })).toBeFocused();
    await expect(page.locator("p.done")).toHaveText("Your blog is ready to write in.");
    await tabTo(page, page.getByRole("button", { name: "Go to the dashboard" }));
    await press(page);
    await expect(page).toHaveURL(`${base}/admin/`);

    // An image: the file input behind the drop zone opens the picker on Enter.
    await go("Media");
    await expect(page).toHaveURL(`${base}/admin/collections/media/`);
    await tabTo(page, page.locator('input[type="file"]'));
    const picked = page.waitForEvent("filechooser");
    await page.keyboard.press("Enter");
    await (await picked).setFiles([png("sunrise.png")]);
    const details = page.getByRole("region", { name: "Details for 1 file" });
    await tabTo(page, details.getByLabel(/Alt text/));
    await page.keyboard.type("The sun over the hills");
    await tabTo(page, details.getByRole("button", { name: "Upload 1 file" }));
    await press(page);
    await expect(page.getByRole("link", { name: /sunrise/ }).getByRole("img", { name: "The sun over the hills" })).toBeVisible();

    // A page to link to, published from the publish box.
    await go("Pages");
    await tabTo(page, page.getByRole("link", { name: "Add new", exact: true }).first());
    await press(page);
    await expect(page).toHaveURL(`${base}/admin/collections/pages/new/`);
    await tabTo(page, page.getByLabel("Title"));
    await page.keyboard.type("About us");
    const publishBox = page.getByRole("group", { name: "Publish", exact: true });
    await tabTo(page, publishBox.getByRole("button", { name: "Publish", exact: true }));
    await press(page);
    await expect(page).toHaveURL(/\/admin\/collections\/pages\/[0-9a-f-]{36}\/$/);
    await expect(page.getByRole("heading", { level: 1, name: "About us" })).toBeFocused();

    // The post.
    await go("Posts");
    await tabTo(page, page.getByRole("link", { name: "Add new", exact: true }).first());
    await press(page);
    await tabTo(page, page.getByLabel("Title"));
    await page.keyboard.type("Hello world");
    const content = page.getByRole("textbox", { name: "Content", exact: true });
    const bar = page.getByRole("toolbar", { name: "Content formatting" });
    /** From the text to a control on its toolbar: one Shift+Tab, then the arrows. */
    const toTool = async (tool: Locator) => {
      await shiftTab(page);
      await expect(bar.locator(":focus")).toHaveCount(1);
      await arrowTo(page, tool);
    };
    await tabTo(page, content);
    await page.keyboard.type("Welcome\nRead elsewhere, or about us.");
    // The first line becomes a heading from the Text style list, by typing: a letter pressed
    // again steps through the options starting with it, in every engine (WebKit opens the
    // list on Space). Focus stays on the list, and Tab goes back to the text.
    await page.keyboard.press("ArrowUp");
    const style = bar.getByRole("combobox", { name: "Text style" });
    await toTool(style);
    await page.keyboard.type("hh");
    await expect(style).toHaveValue("h2");
    await expect(content.getByRole("heading", { level: 2 })).toHaveText("Welcome");
    await tabTo(page, content);
    await page.keyboard.press(KEY.docEnd);
    // Each link's words are picked with Shift and the arrows, from the end, as in setup.spec.ts.
    await page.keyboard.press("ArrowLeft");
    for (let i = 0; i < "about us".length; i++) await page.keyboard.press("Shift+ArrowLeft");
    await toTool(bar.getByRole("button", { name: "Link", exact: true }));
    await press(page);
    const link = page.getByRole("dialog", { name: "Link" });
    await expect(link.getByRole("textbox", { name: "Web address" })).toBeFocused();
    await expectAccessible(page);
    await tabTo(page, link.getByRole("tab", { name: "Web address" }));
    await arrowTo(page, link.getByRole("tab", { name: "Link to a document" }));
    await expect(link.getByRole("tab", { name: "Link to a document" })).toHaveAttribute("aria-selected", "true");
    const doc = link.getByRole("combobox", { name: "Document" });
    await tabTo(page, doc);
    await page.keyboard.type("About");
    await expect(link.getByRole("option", { name: "About us" })).toBeVisible();
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await tabTo(page, link.getByRole("button", { name: "Add link" }));
    await press(page);
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(content).toBeFocused();
    await expect(content.locator("a", { hasText: "about us" })).toBeVisible();

    // From the line's start, so no arrow crosses a link's edge (which takes a press of its own).
    await page.keyboard.press(KEY.home);
    for (let i = 0; i < "Read ".length; i++) await page.keyboard.press("ArrowRight");
    for (let i = 0; i < "elsewhere".length; i++) await page.keyboard.press("Shift+ArrowRight");
    await toTool(bar.getByRole("button", { name: "Link", exact: true }));
    await press(page);
    await expect(link.getByRole("textbox", { name: "Web address" })).toBeFocused();
    await page.keyboard.type("https://example.com/");
    await press(page);
    await expect(content).toBeFocused();
    await expect(content.getByRole("link", { name: "elsewhere" })).toBeVisible();

    // The image, from the toolbar's Insert menu, at the line's end.
    await page.keyboard.press(KEY.end);
    await toTool(bar.getByRole("button", { name: "Insert", exact: true }));
    await press(page);
    await tabTo(page, bar.getByRole("button", { name: "File from Media" }));
    await press(page);
    const library = page.getByRole("dialog", { name: /^Choose from/ });
    await expect(library).toBeVisible();
    await expectAccessible(page);
    await tabTo(page, library.getByRole("button", { name: /sunrise/ }));
    await press(page);
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(content.getByRole("link", { name: "sunrise.png" })).toBeVisible();
    await expectAccessible(page);

    await tabTo(page, publishBox.getByRole("button", { name: "Publish", exact: true }));
    await press(page);
    await expect(publishBox.locator("p").filter({ hasText: /^Status:/ })).toHaveText("Status: Published");
    // Posts autosave after 2 s, so on a slow machine the post may exist before Publish: then
    // focus goes to the status line, as Publish turns into a disabled Update; else its new
    // screen opens with focus on its heading (the page above covers that path every time).
    // Either way it never drops to the page.
    await expect
      .poll(() => page.evaluate(() => (document.activeElement?.tagName === "H1" ? "H1" : document.activeElement?.textContent?.trim())))
      .toMatch(/^(H1|Status:\s+Published)$/);

    // What was published is what was written: the heading, both links and the image.
    api = await apiAs(ADMIN.email, PASSWORD, base);
    const id = /posts\/([0-9a-f-]{36})\//.exec(page.url())![1];
    const post = (await (await api.get(`/api/posts/${id}?depth=0`)).json()) as { status: string; content: unknown };
    const pages = (await (await api.get("/api/pages?depth=0")).json()) as { docs: { id: string }[] };
    const file = (await (await api.get("/api/media?depth=0")).json()) as { docs: { id: string }[] };
    const text = (text: string, marks?: unknown[]) => ({ type: "text", text, ...(marks && { marks }) });
    expect(post.status).toBe("published");
    expect(post.content).toEqual({
      type: "doc",
      content: [
        { type: "heading", attrs: { level: 2 }, content: [text("Welcome")] },
        {
          type: "paragraph",
          content: [
            text("Read "),
            text("elsewhere", [{ type: "link", attrs: { href: "https://example.com/" } }]),
            text(", or "),
            text("about us", [{ type: "link", attrs: { doc: { relationTo: "pages", value: pages.docs[0].id } } }]),
            text("."),
          ],
        },
        { type: "upload", attrs: { relationTo: "media", value: file.docs[0].id } },
      ],
    });

    // Bulk actions: rows picked with Space, moved to the Trash, and Undo.
    for (const title of ["Draft one", "Draft two"]) {
      const res = await api.post("/api/posts", { data: { title } });
      expect(res.status(), await res.text()).toBe(201);
    }
    await go("Posts");
    const rows = page.locator("tbody .name");
    await expect(rows).toHaveCount(3);
    for (const title of (await rows.allTextContents()).filter((t) => t.startsWith("Draft"))) {
      const box = page.getByRole("checkbox", { name: `Select ${title}`, exact: true });
      await tabTo(page, box);
      await press(page, "Space");
      await expect(box).toBeChecked();
    }
    const bulk = page.getByRole("region", { name: "Bulk actions" });
    await expect(bulk.getByText("2 selected")).toBeVisible();
    await expectAccessible(page);
    await tabTo(page, bulk.getByRole("button", { name: "Move to Trash" }));
    await press(page);
    await expect(bulk.getByRole("status")).toHaveText("Moved 2 posts to the Trash.");
    await expect(rows).toHaveText(["Hello world"]);
    await expect(page.getByRole("button", { name: "Undo" })).toBeFocused();
    await expectAccessible(page);
    await press(page);
    await expect(bulk.getByRole("status")).toHaveText("2 posts are back from the Trash.");
    await expect(rows).toHaveCount(3);
  } finally {
    await api?.dispose();
    await own.stop();
  }
});

// A screen taller than the window, its sidebar column taller than its own box: every field
// scrolls into view somewhere, under the top bar or past the publish box if anything is wrong.
// At 1280 only: under 960 px the sidebar is inline, so the publish box can't cover anything.
test.describe("a tall screen", { tag: "@cross" }, () => {
  test.use({ viewport: { width: 1280, height: 500 } });

  test("Tab and Shift+Tab through every field never leave focus under the top bar or the publish box", async ({ page, admin }) => {
    const slug = `tall_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
    const main = Array.from({ length: 30 }, (_, i) => ({ name: `main${i + 1}`, label: `Main ${i + 1}`, type: "text" }));
    const side = Array.from({ length: 10 }, (_, i) => ({ name: `side${i + 1}`, label: `Side ${i + 1}`, type: "text", admin: { position: "sidebar" } }));
    const res = await admin.post("/api/admin/collections", {
      data: { slug, admin: { hidden: true }, versions: { drafts: true }, fields: [...main, ...side] },
    });
    expect(res.status(), await res.text()).toBe(201);
    const made = await admin.post(`/api/${slug}`, { data: { main1: "Tall" } });
    expect(made.status(), await made.text()).toBe(201);
    await signIn(page, "admin");
    await page.goto(`/admin/collections/${slug}/${((await made.json()) as { id: string }).id}/`);
    await expect(page.getByLabel("Main 30", { exact: true })).toBeVisible();

    const down = await tabTo(page, page.getByLabel("Side 10", { exact: true }));
    const publish = page.getByRole("group", { name: "Publish", exact: true }).getByRole("button", { name: "Publish", exact: true });
    await tabTo(page, publish);
    const up = await tabTo(page, page.getByLabel("Main 1", { exact: true }));
    // The check had something to catch: the page scrolled, and so did the sidebar column.
    expect(Math.max(down.page, up.page), "the page never scrolled").toBeGreaterThan(0);
    expect(Math.max(down.side, up.side), "the sidebar column never scrolled").toBeGreaterThan(0);
  });
});

// The builder test from create-delete.spec.ts ("someone who has only used WordPress builds
// Products"), by keyboard alone: Tab, Shift+Tab, the arrows, Enter, Space and Escape. Fields
// are reordered only with Move up, Move down and Move to…, never dragged.
test("the builder test runs by keyboard alone", { tag: "@cross" }, async ({ page, admin }) => {
  test.setTimeout(180_000);
  const slug = `products_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
  const sidebar = page.getByRole("navigation", { name: "Main" });
  const row = (label: string) => page.getByRole("button", { name: new RegExp(`^${label.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}, `) });
  const list = page.getByRole("list", { name: "Fields in Products" });
  const order = () => list.locator(":scope > li > .toggle .label").allTextContents();
  const review = page.getByRole("dialog", { name: "Review changes to Products" });
  const selectAll = () => page.keyboard.press("ControlOrMeta+A");
  /** Type picker: arrows through the radios to `type`, then the label. */
  const add = async (type: string, label: string, more?: (d: Locator) => Promise<void>) => {
    await tabTo(page, page.getByRole("button", { name: "Add field", exact: true }));
    await press(page);
    const d = page.getByRole("dialog", { name: "Add a field to Products" });
    await expect(d).toBeVisible();
    await tabTo(page, d.getByRole("radio", { checked: true }));
    await arrowTo(page, d.getByRole("radio", { name: type, exact: true }), "ArrowDown");
    await expect(d.getByRole("radio", { name: type, exact: true })).toBeChecked();
    await tabTo(page, d.getByRole("textbox", { name: "Label", exact: true }));
    await page.keyboard.type(label);
    await more?.(d);
    await tabTo(page, d.getByRole("button", { name: "Add field" }));
    await press(page);
    await expect(d).toBeHidden();
    // The new row is open, focus on its Label (D7).
    await expect(row(label)).toHaveAttribute("aria-expanded", "true");
    await expect(page.getByRole("textbox", { name: "Label", exact: true })).toBeFocused();
  };
  const saveWith = async (button: string) => {
    await tabTo(page, page.getByRole("button", { name: "Review and save" }));
    await press(page);
    await expect(review.getByRole("heading", { level: 3 }).first()).toBeVisible();
    await expect(review.locator(":focus")).toHaveCount(1);
    await expectAccessible(page);
    await tabTo(page, review.getByRole("button", { name: button }));
    await press(page);
  };
  try {
    await page.goto("/admin/sign-in/");
    await tabTo(page, page.getByLabel("Email"));
    await page.keyboard.type(ADMIN.email);
    await tabTo(page, page.getByLabel("Password", { exact: true }));
    await page.keyboard.type(PASSWORD);
    await press(page);
    await expect(page).toHaveURL(/\/admin\/$/);

    // Content types › Add new › Content, from the sidebar and the Add new menu.
    await tabTo(page, sidebar.getByRole("link", { name: "Content types", exact: true }));
    await press(page);
    await expect(page.getByRole("heading", { level: 1, name: "Content types" })).toBeVisible();
    const addNew = page.getByRole("button", { name: "Add new" });
    await tabTo(page, addNew);
    await press(page);
    await expect(addNew).toHaveAttribute("aria-expanded", "true");
    // Escape shuts the menu and leaves focus on its button.
    await press(page, "Escape");
    await expect(addNew).toHaveAttribute("aria-expanded", "false");
    await expect(addNew).toBeFocused();
    await press(page);
    await tabTo(page, page.getByRole("link", { name: "Content (many items, like Posts)" }));
    await press(page);
    await expect(page).toHaveURL(/\/admin\/content-types\/new\/\?kind=collection$/);

    await tabTo(page, page.getByRole("textbox", { name: "Plural name" }));
    await page.keyboard.type("Products");
    await tabTo(page, page.getByRole("textbox", { name: "Singular name" }));
    await page.keyboard.type("Product");
    const slugBox = page.getByRole("textbox", { name: "Slug" });
    await expect(slugBox).toHaveValue("products");
    await expect(page.getByText("There's already a content type called products.")).toBeVisible();
    await tabTo(page, slugBox);
    await selectAll();
    await page.keyboard.type(slug);
    await tabTo(page, page.getByRole("button", { name: "Create and add fields" }));
    await press(page);
    await expect(page.getByRole("heading", { level: 1, name: "Products › Edit fields" })).toBeFocused();

    await add("Number", "Price");
    await add("Image or file", "Photo", async (d) => {
      await tabTo(page, d.getByRole("checkbox", { name: "Library", exact: true }));
      await press(page, "Space");
      await expect(d.getByRole("checkbox", { name: "Library", exact: true })).toBeChecked();
    });
    await add("Dropdown", "Category", async (d) => {
      await tabTo(page, d.getByRole("textbox", { name: "Label Row 1" }));
      await page.keyboard.type("Tools");
      await tabTo(page, d.getByRole("button", { name: "Add row" }));
      await press(page);
      await expect(d.getByRole("textbox", { name: "Label Row 2" })).toBeFocused();
      await page.keyboard.type("Toys");
    });
    expect(await order()).toEqual(["Title", "Price", "Photo", "Category"]);
    await expectAccessible(page);

    // Move up and Move down keep focus on the button pressed, or on its pair at the end.
    await tabTo(page, page.getByRole("button", { name: "Move Category up" }));
    await press(page);
    expect(await order()).toEqual(["Title", "Price", "Category", "Photo"]);
    await expect(page.getByRole("button", { name: "Move Category up" })).toBeFocused();
    await press(page);
    expect(await order()).toEqual(["Title", "Category", "Price", "Photo"]);
    await tabTo(page, page.getByRole("button", { name: "Move Category down" }));
    await press(page);
    expect(await order()).toEqual(["Title", "Price", "Category", "Photo"]);

    // Move to…, from the More menu: Photo goes to the top. Escape shuts the menu first.
    const more = page.getByRole("button", { name: "More: Photo" });
    await tabTo(page, more);
    await press(page);
    await expect(more).toHaveAttribute("aria-expanded", "true");
    await press(page, "Escape");
    await expect(more).toHaveAttribute("aria-expanded", "false");
    await expect(more).toBeFocused();
    await press(page);
    await tabTo(page, page.getByRole("button", { name: "Move to…" }));
    await press(page);
    const move = page.getByRole("dialog", { name: "Move to…" });
    await expect(move).toBeVisible();
    await expect(move.locator(":focus")).toHaveCount(1);
    await expectAccessible(page);
    await tabTo(page, move.getByRole("button", { name: "Top of the list" }));
    await press(page);
    await expect(move).toBeHidden();
    expect(await order()).toEqual(["Photo", "Title", "Price", "Category"]);
    await expect(row("Photo")).toBeFocused();

    await saveWith("Create Products");
    await expect(page).toHaveURL(new RegExp(`/admin/content-types/edit/${slug}/$`));
    await expect(page.getByRole("heading", { level: 1, name: "Products › Edit fields" })).toBeVisible();
    const made = (await (await admin.get(`/api/admin/collections/${slug}`)).json()) as { schema: { fields: { name: string }[] } };
    expect(made.schema.fields.map((f) => f.name)).toEqual(["photo", "title", "price", "category"]);
    const product = await admin.post(`/api/${slug}`, { data: { title: "Hammer", price: 12, category: "tools" } });
    expect(product.status(), await product.text()).toBe(201);
    const docId = ((await product.json()) as { id: string }).id;

    // Price (USD), its API name changed too: the value moves with it (R21).
    await tabTo(page, row("Price"));
    await press(page);
    await expect(row("Price")).toHaveAttribute("aria-expanded", "true");
    // The panel's first control is one Tab away (D17).
    await tab(page);
    const label = page.getByRole("textbox", { name: "Label", exact: true });
    await expect(label).toBeFocused();
    await selectAll();
    await page.keyboard.type("Price (USD)");
    await tabTo(page, page.getByRole("button", { name: "Change" }));
    await press(page);
    const apiName = page.getByRole("textbox", { name: "Name in the API" });
    await expect(apiName).toBeFocused();
    await selectAll();
    await page.keyboard.type("priceUsd");
    await tab(page);
    await saveWith("Save changes");
    await expect(page.getByText("Saved. Products now has 4 fields.")).toBeVisible();
    let stored = (await (await admin.get(`/api/${slug}/${docId}?depth=0`)).json()) as Record<string, unknown>;
    expect(stored).toMatchObject({ priceUsd: 12 });
    expect(stored).not.toHaveProperty("price");

    // Category goes from its More menu; focus moves to the row that took its place, else Undo.
    await tabTo(page, page.getByRole("button", { name: "More: Category" }));
    await press(page);
    await tabTo(page, page.getByRole("button", { name: "Delete", exact: true }));
    await press(page);
    await expect(row("Category")).toHaveCount(0);
    // It was the last row, so focus is on its Undo; Undo brings it back, focus on its row.
    const undo = page.getByRole("button", { name: "Undo" });
    await expect(undo).toBeFocused();
    await press(page);
    await expect(row("Category")).toBeFocused();
    await tabTo(page, page.getByRole("button", { name: "More: Category" }));
    await press(page);
    await tabTo(page, page.getByRole("button", { name: "Delete", exact: true }));
    await press(page);
    await expect(undo).toBeFocused();
    await saveWith("Delete Category from 1 product and save");
    await expect(page.getByText("Saved. Products now has 3 fields.")).toBeVisible();
    stored = (await (await admin.get(`/api/${slug}/${docId}?depth=0`)).json()) as Record<string, unknown>;
    expect(stored).not.toHaveProperty("category");
  } finally {
    const res = await admin.get(`/api/admin/collections/${slug}`);
    if (res.ok()) {
      const { schemaVersion } = (await res.json()) as { schemaVersion: number };
      await admin.delete(`/api/admin/collections/${slug}?schemaVersion=${schemaVersion}&confirm=true`);
    }
  }
});

/** Signs in on the sign-in page with Tab, typing and Enter. */
async function keyedSignIn(page: Page, email: string, password = PASSWORD) {
  await page.goto("/admin/sign-in/");
  await tabTo(page, page.getByLabel("Email"));
  await page.keyboard.type(email);
  await tabTo(page, page.getByLabel("Password", { exact: true }));
  await page.keyboard.type(password);
  await press(page);
  await expect(page).toHaveURL(/\/admin\/$/);
}

const isUser = (method: string) => (r: Response) => r.request().method() === method && new URL(r.url()).pathname.startsWith("/api/users");

// The users test (step 3, D24) by keyboard alone: add Ann as an Author, make her an Editor, add
// a role that only reads and move her to it, then delete her. A select changes by typing its
// option's start, as a person would; a dialog's Escape and focus return are checked where the
// dialog allows Escape (D22), and a confirm's Cancel where it doesn't.
test("the users test runs by keyboard alone", { tag: "@cross" }, async ({ page }) => {
  test.setTimeout(180_000);
  const name = uniqueTitle("Keyed");
  const email = `${name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}@e2e.test`;
  // No space: WebKit opens a select's list on Space instead of matching it.
  const reviewer = `Keyrole${Date.now().toString(36)}${crypto.randomUUID().slice(0, 4)}`;
  const sidebar = page.getByRole("navigation", { name: "Main" });
  const main = page.getByRole("main");
  const go = async (label: string) => {
    await tabTo(page, sidebar.getByRole("link", { name: label, exact: true }));
    await press(page);
  };
  const box = main.getByRole("group", { name: "Account" });
  const role = box.getByRole("combobox", { name: "Role" });
  const save = async () => {
    const changed = page.waitForResponse(isUser("PATCH"));
    await tabTo(page, box.getByRole("button", { name: "Save and change role" }));
    await press(page);
    expect((await changed).status()).toBe(200);
  };
  let annUrl = "";
  /** Back to Ann from the sidebar: Users, a search for her name, then her row's link. */
  const openAnn = async () => {
    await go("Users");
    await tabTo(page, main.getByRole("searchbox"));
    await page.keyboard.type(name);
    await press(page);
    await tabTo(page, main.getByRole("table").getByRole("link", { name, exact: true }));
    await press(page);
    await expect(page).toHaveURL(annUrl);
    await expect(role).toBeVisible();
  };

  await keyedSignIn(page, ADMIN.email);
  await go("Users");
  await expect(page).toHaveURL(/\/admin\/collections\/users\/$/);
  await tabTo(page, main.getByRole("link", { name: "Add new user", exact: true }));
  await press(page);
  await expect(page).toHaveURL(/\/admin\/collections\/users\/new\/$/);
  await tabTo(page, main.getByRole("textbox", { name: "Name" }));
  await page.keyboard.type(name);
  await tabTo(page, box.getByRole("textbox", { name: /^Email/ }));
  await page.keyboard.type(email);
  await tabTo(page, role);
  await page.keyboard.type("Author");
  await expect(role).toHaveValue("author");
  // Read once and never printed: Ann signs in with it below.
  const password = await box.getByRole("textbox", { name: "Temporary password" }).inputValue();
  await expectAccessible(page);
  const created = page.waitForResponse(isUser("POST"));
  await tabTo(page, box.getByRole("button", { name: "Create user" }));
  await press(page);
  expect((await created).status()).toBe(201);
  await expect(page).toHaveURL(/\/admin\/collections\/users\/(?!new\/)[^/]+\/$/);
  annUrl = page.url();
  await (await apiAs(email, password)).dispose();

  // An Editor now, with one Save.
  await tabTo(page, role);
  await page.keyboard.type("Editor");
  await expect(role).toHaveValue("editor");
  await save();

  // A role that only reads. The dialog's first field takes the focus, and its opener gets it back.
  await go("Roles");
  await expect(page).toHaveURL(/\/admin\/settings\/roles\/$/);
  const addRole = main.getByRole("button", { name: "Add role" }).first();
  await tabTo(page, addRole);
  await press(page);
  const add = page.getByRole("dialog", { name: "Add role" });
  await expect(add.getByRole("textbox", { name: "Name" })).toBeFocused();
  await page.keyboard.type(reviewer);
  await expect(add.getByRole("radio", { name: "Read only" })).toBeChecked();
  await expectAccessible(page);
  await tabTo(page, add.getByRole("button", { name: "Add role" }));
  await press(page);
  await expect(add).toBeHidden();
  await expect(addRole).toBeFocused();
  const row = main.getByRole("table", { name: "Custom" }).getByRole("row").filter({ has: page.getByRole("rowheader", { name: reviewer, exact: true }) });
  await expect(row.getByRole("link", { name: "0 people" })).toBeVisible();

  // Escape shuts the role dialog and gives the focus back to the row's Edit.
  const edit = row.getByRole("button", { name: `Edit ${reviewer}`, exact: true });
  await tabTo(page, edit);
  await press(page);
  const editing = page.getByRole("dialog", { name: "Edit role" });
  await expect(editing.getByRole("textbox", { name: "Name" })).toBeFocused();
  await press(page, "Escape");
  await expect(editing).toBeHidden();
  await expect(edit).toBeFocused();

  // Ann moves to it, and the count follows.
  await openAnn();
  await tabTo(page, role);
  await page.keyboard.type(reviewer);
  await expect(role.locator("option:checked")).toHaveText(reviewer);
  await save();
  await go("Roles");
  await expect(row.getByRole("link", { name: "1 person" })).toBeVisible();
  await expect(row.getByRole("button", { name: `Delete ${reviewer}`, exact: true })).toHaveCount(0);

  // Ann is deleted from her box. The confirm's heading takes the focus; Cancel gives it back.
  await openAnn();
  const remove = box.getByRole("button", { name: "Delete user", exact: true });
  await tabTo(page, remove);
  await press(page);
  const confirm = page.getByRole("dialog", { name: `Delete ${name}?` });
  await expect(confirm.getByRole("heading")).toBeFocused();
  await tabTo(page, confirm.getByRole("button", { name: "Cancel" }));
  await press(page);
  await expect(confirm).toBeHidden();
  await expect(remove).toBeFocused();
  await press(page);
  await tabTo(page, confirm.getByRole("button", { name: `Delete ${name}`, exact: true }));
  await press(page);
  await expect(page).toHaveURL(/\/admin\/collections\/users\/$/);
  await expect(main.getByRole("status").filter({ hasText: `Deleted ${name}.` })).toHaveCount(1);

  // Nobody holds the role now, so it can go. Its confirm's Cancel gives the focus back; after
  // the delete it's on the next row's first action, else the heading (D22).
  await go("Roles");
  const del = row.getByRole("button", { name: `Delete ${reviewer}`, exact: true });
  await tabTo(page, del);
  await press(page);
  const confirmRole = page.getByRole("dialog", { name: `Delete the ${reviewer} role?` });
  await expect(confirmRole.getByRole("heading")).toBeFocused();
  await tabTo(page, confirmRole.getByRole("button", { name: "Cancel" }));
  await press(page);
  await expect(confirmRole).toBeHidden();
  await expect(del).toBeFocused();
  await press(page);
  const deleted = page.waitForResponse((r) => r.request().method() === "DELETE" && new URL(r.url()).pathname.startsWith("/api/admin/roles/"));
  await tabTo(page, confirmRole.getByRole("button", { name: `Delete ${reviewer}`, exact: true }));
  await press(page);
  expect((await deleted).status()).toBe(204);
  await expect(row).toHaveCount(0);
  expect(await page.evaluate(() => !!document.activeElement?.matches("main [data-role], main h1"))).toBe(true);
});

// D8's bulk delete by keyboard: rows picked with Space, the confirm's Cancel gives the focus
// back to the bar's button, and the summary takes it after.
test("a bulk delete of users runs by keyboard alone", { tag: "@cross" }, async ({ page, admin }) => {
  const tag = uniqueTitle("Keybulk");
  const people = [await newUser(admin, "viewer", `${tag} One`), await newUser(admin, "viewer", `${tag} Two`)];
  const main = page.getByRole("main");
  const bar = page.getByRole("region", { name: "Bulk actions" });
  await keyedSignIn(page, ADMIN.email);
  await tabTo(page, page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Users", exact: true }));
  await press(page);
  await tabTo(page, main.getByRole("searchbox"));
  await page.keyboard.type(tag);
  await press(page);
  for (const p of people) {
    const box = main.getByRole("checkbox", { name: `Select ${p.name}`, exact: true });
    await tabTo(page, box);
    await press(page, "Space");
    await expect(box).toBeChecked();
  }
  const opener = bar.getByRole("button", { name: "Delete permanently" });
  await tabTo(page, opener);
  await press(page);
  const dialog = page.getByRole("dialog", { name: "Delete 2 users?" });
  await expect(dialog.getByRole("heading")).toBeFocused();
  await tabTo(page, dialog.getByRole("button", { name: "Cancel" }));
  await press(page);
  await expect(dialog).toBeHidden();
  await expect(opener).toBeFocused();
  await press(page);
  await tabTo(page, dialog.getByRole("button", { name: "Delete permanently" }));
  await press(page);
  await expect(dialog).toBeHidden();
  const said = bar.getByRole("status");
  await expect(said).toHaveText("Deleted 2 users.");
  await expect(said).toBeFocused();
});

// Your account by keyboard alone (D13-D18): its tabs, two sessions ended, a password changed
// after a wrong try, and a key added, copied, rotated and revoked. Each confirm's Cancel gives
// the focus back to its opener. The key form refuses Escape, and so does the secret until it's
// copied; then Escape shuts it.
test("Your account runs by keyboard alone", { tag: "@cross" }, async ({ page, admin }) => {
  test.setTimeout(120_000);
  const user = await newUser(admin, "author");
  // Two other sessions, to end one and then all others.
  const others = [await apiAs(user.email), await apiAs(user.email)];
  const main = page.getByRole("main");
  const choose = async (tabName: string, url: RegExp) => {
    await tabTo(page, page.getByRole("link", { name: tabName }));
    await press(page);
    await expect(page).toHaveURL(url);
    await expect(page.getByRole("link", { name: tabName })).toHaveAttribute("aria-current", "page");
  };
  /** Opens a confirm from `opener`, checks Cancel gives the focus back, then opens it again. */
  const cancelThenReopen = async (opener: Locator, confirm: Locator) => {
    await tabTo(page, opener);
    await press(page);
    await expect(confirm.getByRole("heading")).toBeFocused();
    await tabTo(page, confirm.getByRole("button", { name: "Cancel" }));
    await press(page);
    await expect(confirm).toBeHidden();
    await expect(opener).toBeFocused();
    await press(page);
    await expect(confirm.getByRole("heading")).toBeFocused();
  };
  try {
    await keyedSignIn(page, user.email);
    await tabTo(page, page.getByRole("banner").getByRole("button", { name: /\(\w+\)$/ }));
    await press(page);
    await tabTo(page, page.getByRole("link", { name: "Your account" }));
    await press(page);
    await expect(page).toHaveURL(/\/admin\/account\/$/);
    await choose("Password and sessions", /\/admin\/account\/security\/$/);

    // One other session ended: the next row's button takes the focus, else the heading.
    const sessions = page.getByRole("region", { name: "Where you're signed in" });
    await expect(sessions.getByRole("row")).toHaveCount(4);
    const endOne = page.getByRole("dialog", { name: /^End the session on / });
    await cancelThenReopen(sessions.getByRole("button", { name: /^End session / }).first(), endOne);
    await tabTo(page, endOne.getByRole("button", { name: "End session" }));
    await press(page);
    await expect(endOne).toBeHidden();
    await expect(sessions.getByRole("row")).toHaveCount(3);
    expect(await page.evaluate(() => !!document.activeElement?.matches("main [data-session], main h2"))).toBe(true);

    // The rest: the heading takes the focus.
    const endAll = page.getByRole("dialog", { name: "End your other session?" });
    await cancelThenReopen(main.getByRole("button", { name: "End all other sessions" }), endAll);
    await tabTo(page, endAll.getByRole("button", { name: "End all other sessions" }));
    await press(page);
    await expect(endAll).toBeHidden();
    await expect(sessions.getByRole("row")).toHaveCount(2);
    await expect(page.getByRole("heading", { name: "Where you're signed in" })).toBeFocused();

    // A wrong current password: the summary takes the focus, and its link goes to the field.
    const current = page.getByLabel("Current password", { exact: true });
    await tabTo(page, current);
    await page.keyboard.type("not-the-password");
    await tabTo(page, page.getByLabel("New password", { exact: true }));
    await page.keyboard.type("a-brand-new-passphrase");
    await press(page);
    await expect(current).toHaveAttribute("aria-invalid", "true");
    const summary = main.locator(".summary");
    await expect(summary).toBeFocused();
    await tabTo(page, summary.getByRole("link").first());
    await press(page);
    await expect(current).toBeFocused();
    await page.keyboard.press("ControlOrMeta+A");
    await page.keyboard.type(PASSWORD);
    const changed = page.waitForResponse((r) => r.request().method() === "POST" && new URL(r.url()).pathname === "/api/auth/password");
    await press(page);
    expect((await changed).status()).toBe(204);
    await expect(current).toHaveValue("");

    await choose("API keys", /\/admin\/account\/keys\/$/);
    const opener = main.getByRole("button", { name: "Add key" });
    await tabTo(page, opener);
    await press(page);
    const form = page.getByRole("dialog", { name: "Add an API key" });
    await expect(form.getByRole("textbox", { name: "Name" })).toBeFocused();
    await press(page, "Escape");
    await expect(form).toBeVisible();
    await page.keyboard.type("Keyboard key");
    const read = form.getByRole("checkbox", { name: "All content (and any added later) Read", exact: true });
    await tabTo(page, read);
    await press(page, "Space");
    await expect(read).toBeChecked();
    const created = page.waitForResponse((r) => r.request().method() === "POST" && new URL(r.url()).pathname === "/api/auth/keys");
    // The grid has three boxes per content type, dozens of them once the suite has made many
    // types: too many stops for tabTo's checks on each, so plain Tab presses go on to Add key,
    // the dialog's last stop. Shift+Tab from Name doesn't go round to it in Firefox, which
    // stops on the page and then goes back to Name.
    const submit = form.getByRole("button", { name: "Add key" });
    for (let i = 0; i < 1000 && !(await focused(submit)); i++) await tab(page);
    await expect(submit).toBeFocused();
    await press(page);
    expect((await created).status()).toBe(201);

    const shown = page.getByRole("dialog", { name: "Copy your new key" });
    /** The secret: Escape refused until Copy, then Escape shuts it. */
    const copyAndClose = async () => {
      await expect(shown.getByRole("textbox", { name: "Your new key" })).toBeFocused();
      await press(page, "Escape");
      await expect(shown).toBeVisible();
      await tabTo(page, shown.getByRole("button", { name: "Copy" }));
      await press(page);
      await expect(shown.getByRole("status")).toHaveText("Copied");
      await press(page, "Escape");
      await expect(shown).toBeHidden();
    };
    // A browser's clipboard needs a permission the test can't give every engine; this stands in.
    await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { value: { writeText: async () => {} }, configurable: true }));
    await copyAndClose();
    await expect(opener).toBeFocused();

    // Rotate: a new secret, then the row's Rotate has the focus again.
    const rotate = main.getByRole("button", { name: "Rotate Keyboard key", exact: true });
    const confirmRotate = page.getByRole("dialog", { name: "Rotate Keyboard key?" });
    await cancelThenReopen(rotate, confirmRotate);
    const rotated = page.waitForResponse((r) => r.request().method() === "POST" && /^\/api\/auth\/keys\/[^/]+\/rotate$/.test(new URL(r.url()).pathname));
    await tabTo(page, confirmRotate.getByRole("button", { name: "Rotate key" }));
    await press(page);
    expect((await rotated).status()).toBe(201);
    await copyAndClose();
    await expect(rotate).toBeFocused();

    // Revoke: with no row after it, the section's heading takes the focus (D22).
    const revoke = main.getByRole("button", { name: "Revoke Keyboard key", exact: true });
    const confirm = page.getByRole("dialog", { name: "Revoke Keyboard key?" });
    await cancelThenReopen(revoke, confirm);
    const revoked = page.waitForResponse((r) => r.request().method() === "DELETE" && new URL(r.url()).pathname.startsWith("/api/auth/keys/"));
    await tabTo(page, confirm.getByRole("button", { name: "Revoke key" }));
    await press(page);
    expect((await revoked).status()).toBe(204);
    await expect(revoke).toHaveCount(0);
    await expect(main.getByRole("heading", { level: 2, name: "API keys" })).toBeFocused();
    await expectAccessible(page);
  } finally {
    for (const o of others) await o.dispose();
  }
});

// Admin step 4 by keyboard alone (D12): a lock someone else holds, taken over; a version
// compared with the one before it and restored; the post trashed, found in the Trash and
// restored; then Empty Trash. Each confirm's question takes the focus, with the safe button
// first after it (P15).
test("the step 4 test runs by keyboard alone", { tag: "@cross" }, async ({ page, admin }) => {
  test.setTimeout(180_000);
  // A hidden collection of its own, so its revisions and Trash count are this test's alone.
  const slug = `keys_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
  const made = await admin.post("/api/admin/collections", {
    data: { slug, labels: { singular: "Article", plural: "Articles" }, admin: { hidden: true }, versions: { drafts: true }, fields: [{ name: "title", type: "text", required: true }] },
  });
  expect(made.status(), await made.text()).toBe(201);
  /** A document, sent again while the server answers that the fields just changed. */
  const make = async (title: string) => {
    let res = await admin.post(`/api/${slug}`, { data: { title } });
    for (let i = 0; res.status() === 409 && i < 100 && (await res.text()).includes("fields just changed"); i++) {
      await new Promise((r) => setTimeout(r, 50));
      res = await admin.post(`/api/${slug}`, { data: { title } });
    }
    expect(res.status(), await res.text()).toBe(201);
    return ((await res.json()) as { id: string }).id;
  };
  const radios = page.getByRole("radiogroup", { name: "Versions" }).getByRole("radio");
  const titleRow = page.getByRole("table", { name: /^Changes from / }).getByRole("row").filter({ has: page.getByRole("rowheader", { name: "Title", exact: true }) });
  try {
    const title = uniqueTitle("Keys");
    const id = await make(title);
    for (const t of ["two", "three"]) {
      const saved = await admin.patch(`/api/${slug}/${id}`, { data: { title: `${title} ${t}` } });
      expect(saved.status(), await saved.text()).toBe(200);
    }
    const gone = await admin.delete(`/api/${slug}/${await make(uniqueTitle("Gone"))}`);
    expect(gone.status(), await gone.text()).toBe(204);
    // The Admin holds the post's lock, as an open edit screen would.
    const held = await admin.post(`/api/${slug}/${id}/lock`, { data: {} });
    expect(held.status(), await held.text()).toBe(200);

    await keyedSignIn(page, USERS.editor.email);
    await page.goto(`/admin/collections/${slug}/${id}/`);
    const locked = page.getByRole("dialog", { name: "Ada Admin is editing this article." });
    await expect(locked.getByRole("heading")).toBeFocused();
    await expectAccessible(page);
    await tab(page);
    await expect(locked.getByRole("button", { name: "Go back" })).toBeFocused();
    await tabTo(page, locked.getByRole("button", { name: "Take over" }));
    await press(page);
    await expect(locked).toBeHidden();
    await expect(page.getByLabel("Title")).toBeEditable();

    // Revisions: Browse, then the arrows move down the versions, each against the one before.
    await tabTo(page, page.getByRole("link", { name: "Browse revisions" }));
    await press(page);
    await expect(page).toHaveURL(`/admin/collections/${slug}/${id}/history/`);
    await expect(titleRow.locator("ins")).toHaveText(`added: ${title} three`);
    await expect(radios.nth(1)).toBeChecked();
    await tabTo(page, radios.nth(1));
    await press(page, "ArrowDown");
    await expect(radios.nth(2)).toBeChecked();
    await expect(radios.nth(2)).toBeFocused();
    await expect(titleRow.locator("ins")).toHaveText(`added: ${title} two`);
    await tabTo(page, page.getByRole("button", { name: "Restore this version" }));
    await press(page);
    const restore = page.getByRole("dialog", { name: "Restore this version?" });
    await expect(restore.getByRole("heading")).toBeFocused();
    await tab(page);
    await expect(restore.getByRole("button", { name: "Cancel" })).toBeFocused();
    await tab(page);
    await expect(restore.getByRole("button", { name: "Restore to draft" })).toBeFocused();
    await press(page);
    await expect(page).toHaveURL(`/admin/collections/${slug}/${id}/`);
    await expect(page.getByLabel("Title")).toHaveValue(`${title} two`);
    // Focus lands on the heading, where the restored banner is read from.
    await expect(page.getByRole("heading", { level: 1 })).toBeFocused();

    // The Trash: the post moved there, found by its link, and restored.
    await tabTo(page, page.getByRole("button", { name: "Move to Trash" }));
    await press(page);
    await expect(page).toHaveURL(`/admin/collections/${slug}/`);
    await expect(page.getByText(`Moved “${title} two” to the Trash.`)).toBeVisible();
    await tabTo(page, page.getByRole("link", { name: "Trash (2)", exact: true }));
    await press(page);
    await expect(page).toHaveURL(`/admin/collections/${slug}/?status=trash`);
    await tabTo(page, page.getByRole("button", { name: `Restore ${title} two`, exact: true }));
    await press(page);
    await expect(page.getByText(`“${title} two” is back.`, { exact: true })).toBeVisible();

    await tabTo(page, page.getByRole("button", { name: "Empty Trash" }));
    await press(page);
    const empty = page.getByRole("dialog", { name: "Permanently delete the 1 document in the Trash? This can't be undone." });
    await expect(empty.getByRole("heading")).toBeFocused();
    await expectAccessible(page);
    await tab(page);
    await expect(empty.getByRole("button", { name: "Cancel" })).toBeFocused();
    await tab(page);
    await expect(empty.getByRole("button", { name: "Empty Trash" })).toBeFocused();
    await press(page);
    await expect(page.getByText("Deleted 1.", { exact: true })).toBeVisible();
    await expect(page.getByText("The Trash is empty.")).toBeVisible();
    await expectAccessible(page);
  } finally {
    const res = await admin.get(`/api/admin/collections/${slug}`);
    if (res.ok()) {
      const { schemaVersion } = (await res.json()) as { schemaVersion: number };
      await admin.delete(`/api/admin/collections/${slug}?schemaVersion=${schemaVersion}&confirm=true`);
    }
  }
});

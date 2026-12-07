import type { Locator, Page } from "@playwright/test";
import { ADMIN, PASSWORD, apiAs, expect, expectAccessible, ownInstall, shiftTab, signIn, tab, test } from "./fixtures.ts";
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
    const scrolled = { page: window.scrollY, side: document.querySelector(".side")?.scrollTop ?? 0 };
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

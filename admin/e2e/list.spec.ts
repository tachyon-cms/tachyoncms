import type { APIRequestContext, Page } from "@playwright/test";
import { expect, expectAccessible, signIn, test } from "./fixtures.ts";

/** A collection of its own, hidden from the sidebar so the shell's tests don't see it, with
 * these documents in it (each published unless it's a draft). Returns its list's address. */
async function notes(admin: APIRequestContext, docs: { title: string; draft?: boolean }[], schema: Record<string, unknown> = {}) {
  const slug = `notes_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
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
  for (const doc of docs) {
    const made = await post(admin, `/api/${slug}`, { title: doc.title });
    expect(made.status(), await made.text()).toBe(201);
    const { id } = (await made.json()) as { id: string };
    if (schema.versions && !doc.draft) expect((await admin.post(`/api/${slug}/${id}/publish`)).status()).toBe(200);
  }
  return `/admin/collections/${slug}/`;
}

/** `admin.post`, sent again while the server answers that the fields just changed: other
 * workers adding collections change the folders' schema under this test. */
async function post(admin: APIRequestContext, url: string, data: Record<string, unknown>) {
  for (let i = 0; ; i++) {
    const res = await admin.post(url, { data });
    if (res.status() !== 409 || i === 100 || !(await res.text()).includes("fields just changed")) return res;
    await new Promise((r) => setTimeout(r, 50));
  }
}

const titles = (page: Page) => page.locator("tbody .name");
const tab = (page: Page, name: RegExp) => page.getByRole("navigation", { name: "Filter by status" }).getByRole("link", { name });
const header = (page: Page, name: string) => page.getByRole("columnheader", { name });

test.describe("the list", { tag: "@cross" }, () => {
  test("search, sort with aria-sort, paging, status tabs with counts (a zero tab still shown)", async ({ page, admin }) => {
    const list = await notes(
      admin,
      [{ title: "Banana" }, { title: "Cherry", draft: true }, { title: "100% Date" }, { title: "Apple" }],
      { versions: { drafts: true }, admin: { hidden: true, pagination: { defaultLimit: 2, limits: [2, 5] } } },
    );
    await signIn(page, "editor");
    await page.goto(list);

    await expect(tab(page, /^All \(4\)$/)).toHaveAttribute("aria-current", "page");
    await expect(tab(page, /^Published \(3\)$/)).toBeVisible();
    await expect(tab(page, /^Drafts \(1\)$/)).toBeVisible();
    await expect(tab(page, /^Scheduled \(0\)$/)).toBeVisible();

    // Newest first by default, two a page.
    await expect(header(page, "Updated")).toHaveAttribute("aria-sort", "descending");
    await expect(titles(page)).toHaveText(["Apple", "100% Date"]);
    await expect(page.locator(".pager").getByText("4 items")).toBeVisible();
    await expectAccessible(page);

    // By keyboard, and focus stays on the header after the list reloads.
    await header(page, "Title").getByRole("link").focus();
    await page.keyboard.press("Enter");
    await expect(page).toHaveURL(/[?&]sort=title\b/);
    await expect(header(page, "Title").getByRole("link")).toBeFocused();
    await expect(page.getByRole("status").filter({ hasText: "4 items" })).toBeAttached();
    await expect(header(page, "Title")).toHaveAttribute("aria-sort", "ascending");
    await expect(header(page, "Updated")).not.toHaveAttribute("aria-sort");
    await expect(titles(page)).toHaveText(["100% Date", "Apple"]);
    await header(page, "Title").getByRole("link").click();
    await expect(header(page, "Title")).toHaveAttribute("aria-sort", "descending");
    await expect(titles(page)).toHaveText(["Cherry", "Banana"]);

    // By keyboard onto the last page: Next goes, and focus lands on the heading, not the page.
    await page.getByRole("link", { name: "Next page" }).focus();
    await page.keyboard.press("Enter");
    await expect(page).toHaveURL(/[?&]page=2\b/);
    await expect(page.getByRole("heading", { name: "Notes", level: 1 })).toBeFocused();
    await expect(titles(page)).toHaveText(["Apple", "100% Date"]);
    await expect(page.getByRole("link", { name: "Next page" })).toHaveCount(0);
    await page.goBack();
    await expect(titles(page)).toHaveText(["Cherry", "Banana"]);

    await page.getByLabel("Show").selectOption("5");
    await expect(titles(page)).toHaveText(["Cherry", "Banana", "Apple", "100% Date"]);

    // `%` is matched as itself, not as "anything".
    await page.getByRole("searchbox", { name: "Search notes" }).fill("%");
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await expect(page).toHaveURL(/[?&]search=%25/);
    await expect(titles(page)).toHaveText(["100% Date"]);
    // The tabs count the collection, not the search.
    await expect(tab(page, /^All \(4\)$/)).toBeVisible();

    await tab(page, /^Drafts/).click();
    await expect(tab(page, /^Drafts/)).toHaveAttribute("aria-current", "page");
    await expect(page.getByText("No notes match.")).toBeVisible();
    await page.getByRole("searchbox").fill("");
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await expect(titles(page)).toHaveText(["Cherry"]);
    await expect(page.getByRole("row").filter({ hasText: "Cherry" })).toContainText("Draft");
    await tab(page, /^Scheduled/).click();
    await expect(page.getByText("No notes match.")).toBeVisible();
  });

  test("a collection without drafts has no tabs and no Status column", async ({ page, admin }) => {
    const list = await notes(admin, [{ title: "Plain" }]);
    await signIn(page, "editor");
    await page.goto(list);
    await expect(titles(page)).toHaveText(["Plain"]);
    await expect(page.getByRole("navigation", { name: "Filter by status" })).toHaveCount(0);
    // The page's checkbox heads the first column.
    await expect(page.getByRole("columnheader")).toHaveText([/^Select all on this page$/, /^Title/, /^Updated/]);

    // An address the collection can't take falls back to the defaults instead of breaking.
    await page.goto(`${list}?where=${encodeURIComponent('{"and":5}')}&limit=500&sort=nope&status=draft`);
    await expect(titles(page)).toHaveText(["Plain"]);
    await expect(page.getByLabel("Show")).toHaveValue("10");
    await expect(header(page, "Updated")).toHaveAttribute("aria-sort", "descending");
  });

  test("empty and no-match states show their text and actions", async ({ page, admin }) => {
    const empty = await notes(admin, []);
    await signIn(page, "editor");
    await page.goto(empty);
    await expect(page.getByText("No notes yet.")).toBeVisible();
    await expect(page.getByRole("link", { name: "Add new" })).toHaveCount(2);
    await expectAccessible(page);
    // A tab where there are no drafts isn't a filter.
    await page.goto(`${empty}?status=draft`);
    await expect(page.getByText("No notes yet.")).toBeVisible();

    const one = await notes(admin, [{ title: "Only" }]);
    await page.goto(`${one}?search=nothing-like-it`);
    await expect(page.getByText("No notes match.")).toBeVisible();
    await expect(page.getByRole("searchbox")).toHaveValue("nothing-like-it");
    await page.getByRole("link", { name: "Clear search and filters" }).click();
    await expect(titles(page)).toHaveText(["Only"]);
    await expect(page.getByRole("searchbox")).toHaveValue("");
    await expect(page).not.toHaveURL(/search=/);
  });

  // Step 20 adds the row checkboxes, and with them the Viewer's "no checkboxes" check.
  test("Viewer: no Add new, no Trash", async ({ page, admin, newContext }) => {
    const list = await notes(admin, [{ title: "Read me" }, { title: "Keep me" }]);
    await signIn(page, "viewer");
    await page.goto(list);
    await expect(titles(page)).toHaveText(["Keep me", "Read me"]);
    await expect(page.getByRole("link", { name: "Add new" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: /^Trash/ })).toHaveCount(0);
    // Nothing here is theirs to change, so each row offers View, not Edit.
    // Each names its row, as Trash does.
    await expect(page.getByRole("link", { name: "View Keep me", exact: true })).toBeVisible();
    await expect(page.getByRole("link", { name: "View Read me", exact: true })).toBeVisible();
    await expect(page.getByRole("link", { name: /^Edit / })).toHaveCount(0);
    await expectAccessible(page);

    // An Editor has Trash, with Undo.
    const editor = await (await newContext()).newPage();
    await signIn(editor, "editor");
    await editor.goto(list);
    await editor.getByRole("button", { name: "Trash Read me" }).click();
    await expect(editor.getByRole("main").getByText("Moved “Read me” to the Trash.")).toBeVisible();
    await expect(titles(editor)).toHaveText(["Keep me"]);
    await editor.getByRole("button", { name: "Undo" }).click();
    await expect(editor.getByRole("main").getByText("“Read me” is back from the Trash.")).toBeVisible();
    // Restoring counts as a change, so it's the newest again.
    await expect(titles(editor)).toHaveText(["Read me", "Keep me"]);
  });

  test("breadcrumb All articles › Recipes › Cakes and subfolder rows", async ({ page, admin, newContext }) => {
    // A collection of its own, so its top level holds only this test's folders.
    const list = await notes(admin, [{ title: "At the top" }], {
      folders: true,
      labels: { singular: "Article", plural: "Articles" },
    });
    const slug = list.split("/")[3];
    const folder = async (name: string, parent: string | null) => {
      const res = await post(admin, "/api/folders", { name, folder: parent, collections: [slug] });
      expect(res.status(), await res.text()).toBe(201);
      return ((await res.json()) as { id: string }).id;
    };
    const file = async (title: string, into: string) => {
      const res = await post(admin, `/api/${slug}`, { title, folder: into });
      expect(res.status(), await res.text()).toBe(201);
    };
    const recipes = await folder("Recipes", null);
    const cakes = await folder("Cakes", recipes);
    await file("Bread", recipes);
    await file("Sponge", cakes);
    await file("Scones", cakes);

    const trail = page.getByRole("navigation", { name: "Breadcrumb" });
    const folderRow = (name: string) => page.getByRole("row").filter({ has: page.getByRole("link", { name, exact: true }) });
    await signIn(page, "editor");
    await page.goto(list);
    await expect(trail).toHaveText("All articles");
    await expect(page.locator("tbody .folder")).toHaveText(["Recipes"]);
    // Bread and the Cakes folder.
    await expect(folderRow("Recipes")).toContainText("2 items");
    await expect(titles(page)).toHaveText(["At the top"]);

    await page.getByRole("link", { name: "Recipes", exact: true }).click();
    await expect(page).toHaveURL(new RegExp(`[?&]folder=${recipes}`));
    await expect(trail).toHaveText(/^All articles\s*›\s*Recipes$/);
    await expect(folderRow("Cakes")).toContainText("2 items");
    await expect(titles(page)).toHaveText(["Bread"]);

    await page.getByRole("link", { name: "Cakes", exact: true }).click();
    await expect(trail).toHaveText(/^All articles\s*›\s*Recipes\s*›\s*Cakes$/);
    await expect(trail.getByText("Cakes")).toHaveAttribute("aria-current", "page");
    await expect(page.locator("tbody .folder")).toHaveCount(0);
    await expect(titles(page)).toHaveText(["Scones", "Sponge"]);
    await expectAccessible(page);

    // Back returns up a level; the trail goes straight to any level above.
    await page.goBack();
    await expect(titles(page)).toHaveText(["Bread"]);
    await page.goForward();
    await expect(titles(page)).toHaveText(["Scones", "Sponge"]);
    await trail.getByRole("link", { name: "Recipes" }).click();
    await expect(titles(page)).toHaveText(["Bread"]);
    await trail.getByRole("link", { name: "All articles" }).click();
    await expect(titles(page)).toHaveText(["At the top"]);

    // A new folder lands where you are.
    await page.getByRole("button", { name: "New folder" }).click();
    await page.getByRole("textbox", { name: "Folder name" }).fill("Pies");
    await page.getByRole("button", { name: "Create folder" }).click();
    await expect(page.locator("tbody .folder")).toHaveText(["Pies", "Recipes"]);
    await expect(folderRow("Pies")).toContainText("0 items");
    await expect(page.getByRole("button", { name: "New folder" })).toBeFocused();
    await expectAccessible(page);

    // An address naming junk, or a folder that isn't there, shows the top level.
    await page.goto(`${list}?folder=nope`);
    await expect(titles(page)).toHaveText(["At the top"]);
    await page.goto(`${list}?folder=0193a5b2-7c1d-7000-8000-00000000dead`);
    await expect(page.getByRole("main").getByText("That folder isn’t there, or you can’t see it.")).toBeVisible();
    await expect(page).not.toHaveURL(/folder=/);
    await expect(titles(page)).toHaveText(["At the top"]);
    // The notice goes with the next move.
    await page.getByRole("link", { name: "Recipes", exact: true }).click();
    await expect(page.getByRole("main").getByText("That folder isn’t there, or you can’t see it.")).toHaveCount(0);

    // A Viewer browses folders but can't make one.
    const viewer = await (await newContext()).newPage();
    await signIn(viewer, "viewer");
    await viewer.goto(`${list}?folder=${cakes}`);
    await expect(viewer.getByRole("navigation", { name: "Breadcrumb" })).toHaveText(/Cakes$/);
    await expect(titles(viewer)).toHaveText(["Scones", "Sponge"]);
    await expect(viewer.getByRole("button", { name: "New folder" })).toHaveCount(0);
  });

  test("a status tab keeps to the folder and counts by it; a search looks in every folder", async ({ page, admin }) => {
    const list = await notes(admin, [{ title: "Loose" }], { folders: true, versions: { drafts: true } });
    const slug = list.split("/")[3];
    const made = await post(admin, "/api/folders", { name: "Box", collections: [slug] });
    expect(made.status(), await made.text()).toBe(201);
    const box = ((await made.json()) as { id: string }).id;
    for (const [title, draft] of [["Boxed live", false], ["Boxed draft", true]] as const) {
      const res = await post(admin, `/api/${slug}`, { title, folder: box });
      expect(res.status(), await res.text()).toBe(201);
      const { id } = (await res.json()) as { id: string };
      if (!draft) expect((await admin.post(`/api/${slug}/${id}/publish`)).status()).toBe(200);
    }
    const boxRow = page.getByRole("row").filter({ has: page.getByRole("link", { name: "Box", exact: true }) });
    await signIn(page, "editor");
    await page.goto(list);
    await expect(boxRow).toContainText("2 items");
    await tab(page, /^Drafts/).click();
    await expect(boxRow).toContainText("1 item");
    await expect(titles(page)).toHaveCount(0);
    await expect(page.getByText("No notes match.")).toHaveCount(0);

    await page.getByRole("link", { name: "Box", exact: true }).click();
    await expect(titles(page)).toHaveText(["Boxed draft"]);
    await tab(page, /^All/).click();
    await expect(titles(page)).toHaveText(["Boxed draft", "Boxed live"]);

    // From inside Box, a search finds what's outside it.
    await page.getByRole("searchbox").fill("Loose");
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await expect(titles(page)).toHaveText(["Loose"]);
    await expect(page.locator(".note")).toHaveText("Searching all folders.");
    // Said once by the status line, too.
    await expect(page.getByRole("status").filter({ hasText: "Searching all folders." })).toBeAttached();
    await expect(page.locator("tbody .folder")).toHaveCount(0);
    await expectAccessible(page);
    await page.getByRole("searchbox").fill("");
    await page.getByRole("button", { name: "Search", exact: true }).click();
    await expect(titles(page)).toHaveText(["Boxed draft", "Boxed live"]);
    await expect(page.locator(".note")).toHaveCount(0);
    await expect(page.getByRole("status").filter({ hasText: "Searching all folders." })).toHaveCount(0);
  });

  test("paging and sorting don't read the folders again; past 100 folders, Show more", async ({ page, admin }) => {
    const list = await notes(admin, [{ title: "One" }, { title: "Two" }, { title: "Three" }], {
      folders: true,
      admin: { hidden: true, pagination: { defaultLimit: 2, limits: [2, 5] } },
    });
    const slug = list.split("/")[3];
    for (let i = 1; i <= 101; i += 10) {
      await Promise.all(
        Array.from({ length: Math.min(10, 102 - i) }, async (_, k) => {
          const name = `F${String(i + k).padStart(3, "0")}`;
          const res = await post(admin, "/api/folders", { name, collections: [slug] });
          expect(res.status(), await res.text()).toBe(201);
        }),
      );
    }
    const reads: string[] = [];
    page.on("request", (r) => {
      const url = decodeURIComponent(r.url());
      if (url.includes("/api/folders") || url.includes("[folder][equals]")) reads.push(url);
    });
    const loaded = async (n: number) => {
      await expect(page.locator("tbody .folder")).toHaveCount(n);
      await expect(page.locator("tbody .count").filter({ hasText: "…" })).toHaveCount(0);
    };
    await signIn(page, "editor");
    await page.goto(list);
    await loaded(100);
    await expect(page.locator("tbody .folder").last()).toHaveText("F100");
    // One list of folders, then a document count and a folder count for each.
    expect(reads.filter((u) => u.includes("sort=name"))).toHaveLength(1);
    expect(reads).toHaveLength(201);

    await page.getByRole("link", { name: "Next page" }).click();
    await expect(titles(page)).toHaveText(["One"]);
    await expect(page.locator("tbody .folder")).toHaveCount(0);
    await page.getByRole("link", { name: "Previous page" }).click();
    await loaded(100);
    await header(page, "Title").getByRole("link").click();
    await expect(titles(page)).toHaveText(["One", "Three"]);
    await loaded(100);
    expect(reads).toHaveLength(201);

    // Two clicks in a row read the next page once, and append it once. Both are sent before
    // the page can answer: a real dblclick's second click can land on the F101 row that took
    // the button's place, if the first read came back between them.
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.getByRole("button", { name: "Show 1 more folder" }).evaluate((b: HTMLElement) => {
      b.click();
      b.click();
    });
    await loaded(101);
    expect(reads.filter((u) => u.includes("sort=name"))).toHaveLength(2);
    expect(errors).toEqual([]);
    await expect(page.locator("tbody .folder").last()).toHaveText("F101");
    await expect(page.getByRole("button", { name: /more folder/ })).toHaveCount(0);
  });

  test("a folder above one the caller can't read shows as …", async ({ page, admin }) => {
    const list = await notes(admin, [], { folders: true, labels: { singular: "Article", plural: "Articles" } });
    const slug = list.split("/")[3];
    // Only an Admin reads this collection, so only an Admin reads a folder made for it alone.
    const secret = `secret_${slug}`;
    const made = await admin.post("/api/admin/collections", {
      data: { slug: secret, admin: { hidden: true }, access: { read: { role: "admin" } }, fields: [{ name: "title", type: "text" }] },
    });
    expect(made.status(), await made.text()).toBe(201);
    const folder = async (name: string, parent: string | null, collections: string[]) => {
      const res = await post(admin, "/api/folders", { name, folder: parent, collections });
      expect(res.status(), await res.text()).toBe(201);
      return ((await res.json()) as { id: string }).id;
    };
    const hidden = await folder("Hidden", null, [secret]);
    const inner = await folder("Inner", hidden, [slug]);
    const res = await post(admin, `/api/${slug}`, { title: "Deep", folder: inner });
    expect(res.status(), await res.text()).toBe(201);

    await signIn(page, "editor");
    await page.goto(`${list}?folder=${inner}`);
    await expect(page.getByRole("navigation", { name: "Breadcrumb" })).toHaveText(/^All articles\s*›\s*…\s*›\s*Inner$/);
    await expect(titles(page)).toHaveText(["Deep"]);
    // The hidden one itself is as unknown as one that isn't there.
    await page.goto(`${list}?folder=${hidden}`);
    await expect(page.getByRole("main").getByText("That folder isn’t there, or you can’t see it.")).toBeVisible();
    await expect(page).not.toHaveURL(/folder=/);
  });

  test("markup-like and unbroken titles render as text", async ({ page, admin }) => {
    // Each browser's run makes its own pair on the shared server, hence first().
    const markup = "<img src=x onerror=alert(1)>";
    const long = "a".repeat(300);
    const ids: string[] = [];
    for (const title of [markup, long]) {
      const res = await admin.post("/api/articles", { data: { title } });
      expect(res.status(), await res.text()).toBe(201);
      ids.push(((await res.json()) as { id: string }).id);
    }
    page.on("dialog", (d) => {
      throw new Error(`a dialog opened: ${d.message()}`);
    });
    await page.setViewportSize({ width: 320, height: 800 });
    await signIn(page, "editor");
    await expect(page.getByRole("region", { name: "Recently edited" }).getByRole("link", { name: markup, exact: true }).first()).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);

    await page.goto("/admin/collections/articles/?search=onerror");
    await expect(page.getByRole("link", { name: markup, exact: true }).first()).toBeVisible();
    await expect(page.locator("img[src=x]")).toHaveCount(0);
    // The edit screen's heading too.
    await page.getByRole("link", { name: markup, exact: true }).first().click();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(markup);
    await expect(page.locator("img[src=x]")).toHaveCount(0);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.goto(`/admin/collections/articles/?search=${long}`);
    await expect(page.getByRole("link", { name: long, exact: true }).first()).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await expectAccessible(page);
    await page.getByRole("link", { name: long, exact: true }).first().click();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(long);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    // And the notice a trash from the edit screen leaves on the list. This run's own, so no
    // other browser's run loses the one it's looking at.
    await page.goto(`/admin/collections/articles/${ids[0]}/`);
    await page.getByRole("button", { name: "Move to Trash" }).click();
    await expect(page).toHaveURL(/\/admin\/collections\/articles\/$/);
    await expect(page.getByRole("main").getByText(`Moved “${markup}” to the Trash.`)).toBeVisible();
    await expect(page.locator("img[src=x]")).toHaveCount(0);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  });
});

test.describe("the Scheduled tab", () => {
  test("scheduled posts list soonest first with their times", async ({ page, admin }) => {
    const list = await notes(admin, [{ title: "Later", draft: true }, { title: "Sooner", draft: true }, { title: "Unscheduled", draft: true }], {
      versions: { drafts: true },
    });
    const slug = list.split("/")[3]!;
    const { docs } = (await (await admin.get(`/api/${slug}?draft=true&limit=10`)).json()) as { docs: { id: string; title: string }[] };
    const id = (title: string) => docs.find((d) => d.title === title)!.id;
    // Noon UTC is the same date in every zone the browser might run in.
    for (const [title, times] of [
      ["Later", { publishAt: "2030-06-01T12:00:00Z" }],
      ["Sooner", { publishAt: "2030-03-01T12:00:00Z", unpublishAt: "2031-01-01T12:00:00Z" }],
    ] as const) {
      const res = await admin.put(`/api/${slug}/${id(title)}/schedule`, { data: times });
      expect(res.status(), await res.text()).toBe(200);
    }
    // Exact, as "Unpublishes" holds it too.
    const publishes = () => page.getByRole("columnheader", { name: "Publishes", exact: true });
    await signIn(page, "editor");
    await page.goto(list);
    await tab(page, /^Scheduled \(2\)$/).click();

    await expect(titles(page)).toHaveText(["Sooner", "Later"]);
    await expect(page.getByRole("columnheader")).toHaveText([/^Select all on this page$/, /^Title/, /^Publishes/, /^Unpublishes/, /^Status/, /^Updated/]);
    await expect(publishes()).toHaveAttribute("aria-sort", "ascending");
    const sooner = page.getByRole("row").filter({ hasText: "Sooner" });
    await expect(sooner.locator("time").first()).toContainText("Mar 1, 2030");
    await expect(sooner.locator("time").first()).toHaveAttribute("title", /^in /);
    await expect(sooner.locator("time").nth(1)).toContainText("Jan 1, 2031");
    await expectAccessible(page);

    // The header flips it, by keyboard like the others.
    await publishes().getByRole("link").focus();
    await page.keyboard.press("Enter");
    await expect(page).toHaveURL(/[?&]sort=-_publishAt\b/);
    await expect(publishes()).toHaveAttribute("aria-sort", "descending");
    await expect(titles(page)).toHaveText(["Later", "Sooner"]);

    // Back on All, no Publishes column and newest first.
    await tab(page, /^All/).click();
    await expect(publishes()).toHaveCount(0);
    await expect(header(page, "Updated")).toHaveAttribute("aria-sort", "descending");
  });
});

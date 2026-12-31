import type { APIRequestContext, Page } from "@playwright/test";
import { USERS, apiAs, expect, expectAccessible, newUser, signIn, test, uniqueTitle } from "./fixtures.ts";

// Document locking end to end (D9, [B2]). Each test has hidden collections of its own, so no
// other spec's editors hold its locks.

/** The collections this test made, removed after it so runs don't pile them up. */
let made: string[] = [];

/** A hidden collection of its own keeping drafts without autosave, called Articles. Returns its slug. */
async function collection(admin: APIRequestContext, schema: Record<string, unknown> = {}) {
  const slug = `lock_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
  made.push(slug);
  const res = await admin.post("/api/admin/collections", {
    data: {
      slug,
      labels: { singular: "Article", plural: "Locked articles" },
      admin: { hidden: true, useAsTitle: "title" },
      versions: { drafts: true },
      fields: [{ name: "title", type: "text", required: true }],
      ...schema,
    },
  });
  expect(res.status(), await res.text()).toBe(201);
  return slug;
}

/** A document, sent again while the server answers that the fields just changed (other
 * workers adding collections). Returns its ID. */
async function make(api: APIRequestContext, slug: string) {
  const data = { title: uniqueTitle("Spring sale") };
  let res = await api.post(`/api/${slug}`, { data });
  for (let i = 0; res.status() === 409 && i < 100 && (await res.text()).includes("fields just changed"); i++) {
    await new Promise((r) => setTimeout(r, 50));
    res = await api.post(`/api/${slug}`, { data });
  }
  expect(res.status(), await res.text()).toBe(201);
  return ((await res.json()) as { id: string }).id;
}

const title = (page: Page) => page.getByLabel("Title");
const saveDraft = (page: Page) => page.getByRole("group", { name: "Publish", exact: true }).getByRole("button", { name: "Save draft", exact: true });
const isLockPost = (url: string, method: string) => method === "POST" && url.endsWith("/lock");

/** Opens the document and waits for its first take to answer `status`. */
async function open(page: Page, slug: string, id: string, status: 200 | 409) {
  const took = page.waitForResponse((r) => isLockPost(r.url(), r.request().method()));
  await page.goto(`/admin/collections/${slug}/${id}/`);
  expect((await took).status()).toBe(status);
  await expect(title(page)).toHaveValue(/Spring sale/);
}

/** Opens the document holding the lock: no dialog, and the form editable. */
async function openHeld(page: Page, slug: string, id: string) {
  await open(page, slug, id, 200);
  await expect(title(page)).toBeEditable();
  await expect(page.getByRole("dialog")).toHaveCount(0);
}

/** axe and reflow again at 320 px (D12), then back to the width the test had. */
async function atNarrow(page: Page) {
  const before = page.viewportSize()!;
  await page.setViewportSize({ width: 320, height: 800 });
  await expectAccessible(page);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
  await page.setViewportSize(before);
}

/** The tab coming back into view renews its lock, as switching back to it would. */
const backToTab = (page: Page) => page.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));

/** A second browser signed in as `who`. */
async function browserAs(newContext: () => Promise<import("@playwright/test").BrowserContext>, who: { email: string }) {
  const page = await (await newContext()).newPage();
  await signIn(page, who);
  return page;
}

test.describe("Locks", () => {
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

  test("two editors: warning, view only, take over, the first is told", { tag: "@cross" }, async ({ page, admin, newContext }) => {
    const slug = await collection(admin);
    const id = await make(admin, slug);
    await signIn(page, "admin");
    await openHeld(page, slug, id);
    await title(page).fill("Spring sale, typed");

    const other = await browserAs(newContext, USERS.editor);
    await open(other, slug, id, 409);
    const dialog = other.getByRole("dialog", { name: "Ada Admin is editing this article." });
    await expect(dialog).toContainText(/Last active .+\./);
    await expectAccessible(other);
    await atNarrow(other);
    await dialog.getByRole("button", { name: "View only" }).click();
    await expect(other.getByText("Ada Admin is editing. You're viewing only.")).toBeVisible();
    await expect(title(other)).not.toBeEditable();
    await expectAccessible(other);
    await atNarrow(other);
    await other.getByRole("button", { name: "Take over" }).click();
    await expect(title(other)).toBeEditable();
    await expect(other.getByText(/You're viewing only/)).toHaveCount(0);

    await backToTab(page);
    await expect(page.getByRole("alert")).toContainText(/Eddie Editor took over editing\. Your changes since .+ weren't saved\./);
    await expect(title(page)).toHaveValue("Spring sale, typed");
    await expect(title(page)).not.toBeEditable();
    await expectAccessible(page);
    await atNarrow(page);
    // Nothing of the first editor's is sent once it was taken: a save by key sends no PATCH
    // before a request the page makes after it has answered.
    await expect(page.getByText("Eddie Editor is editing this.", { exact: true })).toBeVisible();
    await expect(saveDraft(page)).toHaveCount(0);
    const sent: string[] = [];
    page.on("request", (r) => void sent.push(`${r.method()} ${new URL(r.url()).pathname}`));
    await page.keyboard.press("ControlOrMeta+s");
    await page.evaluate(() => fetch("/api/auth/me").then((r) => r.status));
    expect(sent.at(-1)).toBe("GET /api/auth/me");
    expect(sent.filter((r) => r.startsWith("PATCH"))).toEqual([]);
    expect(((await (await admin.get(`/api/${slug}/${id}?draft=true`)).json()) as { title: string }).title).not.toBe("Spring sale, typed");
  });

  test("Copy my changes then Take back", async ({ page, admin }) => {
    const slug = await collection(admin);
    const id = await make(admin, slug);
    await signIn(page, "admin");
    await openHeld(page, slug, id);
    // A browser's clipboard needs a permission the test can't give every engine; this stands in.
    await page.evaluate(() => {
      const w = window as unknown as { copied: string[] };
      w.copied = [];
      Object.defineProperty(navigator, "clipboard", { value: { writeText: async (s: string) => void w.copied.push(s) }, configurable: true });
    });
    await title(page).fill("Spring sale, typed");

    const editor = await apiAs(USERS.editor.email);
    const took = await editor.post(`/api/${slug}/${id}/lock`, { data: { takeOver: true } });
    expect(took.status(), await took.text()).toBe(200);
    const { lockToken } = (await took.json()) as { lockToken: string };
    const theirs = uniqueTitle("Their save");
    const saved = await editor.patch(`/api/${slug}/${id}`, { data: { title: theirs }, headers: { "tachyon-if-not-locked": "true", "tachyon-lock-token": lockToken } });
    expect(saved.status(), await saved.text()).toBe(200);

    await backToTab(page);
    const banner = page.getByRole("alert");
    await expect(banner).toContainText("Eddie Editor took over editing.");
    await banner.getByRole("button", { name: "Copy my changes" }).click();
    await expect.poll(() => page.evaluate(() => (window as unknown as { copied: string[] }).copied.join("\n"))).toContain("Title: Spring sale, typed");

    await page.getByRole("button", { name: "Take back" }).click();
    const confirm = page.getByRole("dialog", { name: "Taking back replaces your unsaved changes with Eddie Editor's last save." });
    await expect(confirm).toBeVisible();
    await expectAccessible(page);
    await atNarrow(page);
    await confirm.getByRole("button", { name: "Take back" }).click();
    await expect(title(page)).toHaveValue(theirs);
    await expect(title(page)).toBeEditable();
    await expect(page.getByText("Eddie Editor took over editing.")).toHaveCount(0);
    // The editor's take is gone: their next write is refused.
    const late = await editor.patch(`/api/${slug}/${id}`, { data: { title: "late" }, headers: { "tachyon-if-not-locked": "true", "tachyon-lock-token": lockToken } });
    expect(late.status()).toBe(423);
    await editor.dispose();
  });

  test("a save after someone took over answers 423 and keeps the typing", async ({ page, admin }) => {
    const slug = await collection(admin);
    const id = await make(admin, slug);
    await signIn(page, "admin");
    await openHeld(page, slug, id);
    await title(page).fill("Spring sale, typed");

    const editor = await apiAs(USERS.editor.email);
    expect((await editor.post(`/api/${slug}/${id}/lock`, { data: { takeOver: true } })).status()).toBe(200);
    const refused = page.waitForResponse((r) => r.request().method() === "PATCH" && r.url().includes(`/api/${slug}/${id}`));
    await saveDraft(page).click();
    expect((await refused).status()).toBe(423);
    await expect(page.getByRole("alert")).toContainText("Eddie Editor took over editing.");
    await expect(title(page)).toHaveValue("Spring sale, typed");
    await expect(title(page)).not.toBeEditable();
    await editor.dispose();
  });

  test("leaving releases the lock at once", async ({ page, admin, newContext }) => {
    const slug = await collection(admin);
    const id = await make(admin, slug);
    await signIn(page, "admin");
    await openHeld(page, slug, id);

    const released = page.waitForResponse((r) => r.request().method() === "DELETE" && r.url().endsWith(`/api/${slug}/${id}/lock`));
    await page.getByRole("link", { name: "Locked articles", exact: true }).click();
    await expect(page).toHaveURL(new RegExp(`/admin/collections/${slug}/$`));
    expect((await released).status()).toBe(204);

    const other = await browserAs(newContext, USERS.editor);
    await openHeld(other, slug, id);
  });

  test("a reload keeps editing without a dialog", async ({ page, admin, browserName }) => {
    // The route below makes Playwright's WebKit drop the keepalive release sent on unload.
    test.skip(browserName === "webkit", "WebKit drops a keepalive request sent on unload while a route is set");
    const slug = await collection(admin);
    const id = await make(admin, slug);
    await signIn(page, "admin");
    await openHeld(page, slug, id);

    // The new page's take waits until the old page's pagehide release has landed at the server.
    // A release landing after a new take is the server's case (2.4): an old token frees nothing.
    let held = 0;
    let unreleased: unknown;
    await page.route(`**/api/${slug}/${id}/lock`, async (route) => {
      if (route.request().method() === "POST" && held++ === 0) {
        try {
          await expect
            .poll(async () => ((await (await admin.get(`/api/${slug}/${id}/lock`)).json()) as { lockedBy: unknown }).lockedBy, { timeout: 10_000 })
            .toBeNull();
        } catch (e) {
          // Failed here, the take is refused rather than left hanging, and the test says why below.
          unreleased = e;
          return route.abort();
        }
      }
      await route.fallback();
    });
    // The new page's take answers, or is refused above.
    const settled = Promise.race([
      page.waitForResponse((r) => isLockPost(r.url(), r.request().method())).catch(() => {}),
      page.waitForEvent("requestfailed", (r) => isLockPost(r.url(), r.method())).catch(() => {}),
    ]);
    await page.reload();
    await settled;
    expect(unreleased, "the old page's pagehide release never landed").toBeUndefined();
    await expect(title(page)).toBeEditable();
    await expect(title(page)).toHaveValue(/Spring sale/);
    expect(held).toBe(1);
    await expect(page.getByRole("dialog")).toHaveCount(0);
  });

  test("your second tab: Edit here, and the first tab is told", async ({ page, admin, newContext }) => {
    const slug = await collection(admin);
    const id = await make(admin, slug);
    await signIn(page, "admin");
    await openHeld(page, slug, id);

    const second = await browserAs(newContext, USERS.admin);
    await open(second, slug, id, 409);
    const dialog = second.getByRole("dialog", { name: "You're editing this in another tab." });
    await expect(dialog).toBeVisible();
    await expectAccessible(second);
    await dialog.getByRole("button", { name: "Edit here" }).click();
    await expect(title(second)).toBeEditable();
    await expect(second.getByRole("dialog")).toHaveCount(0);

    await backToTab(page);
    await expect(page.getByRole("alert")).toContainText("You took over in another tab.");
    await expect(title(page)).not.toBeEditable();
  });

  test("a global locks too: named with its label, and Go back goes to the dashboard", async ({ page, admin }) => {
    const slug = `lockg_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
    made.push(slug);
    const res = await admin.post("/api/admin/collections", {
      data: { slug, kind: "global", labels: { singular: "Shop Settings", plural: "Shop Settings" }, fields: [{ name: "tagline", type: "text", label: "Tagline" }] },
    });
    expect(res.status(), await res.text()).toBe(201);
    expect((await admin.patch(`/api/globals/${slug}`, { data: { tagline: "Fresh bread daily" } })).status()).toBe(200);
    const editor = await apiAs(USERS.editor.email);
    expect((await editor.post(`/api/globals/${slug}/lock`, { data: {} })).status()).toBe(200);
    await editor.dispose();

    await signIn(page, "admin");
    const took = page.waitForResponse((r) => isLockPost(r.url(), r.request().method()));
    await page.goto(`/admin/globals/${slug}/`);
    expect((await took).status()).toBe(409);
    const dialog = page.getByRole("dialog", { name: "Eddie Editor is editing Shop Settings." });
    await expect(dialog).toBeVisible();
    await expectAccessible(page);
    await expect(page.getByLabel("Tagline")).not.toBeEditable();
    await dialog.getByRole("button", { name: "Go back" }).click();
    await expect(page).toHaveURL(/\/admin\/$/);
  });

  test("a held lock lapses after its duration", async ({ page, admin }) => {
    // The server's shortest duration is a minute.
    test.setTimeout(150_000);
    const slug = await collection(admin, { lockDocuments: { duration: 60 } });
    const id = await make(admin, slug);
    // The editor takes it and goes away without a word.
    const editor = await apiAs(USERS.editor.email);
    expect((await editor.post(`/api/${slug}/${id}/lock`, { data: {} })).status()).toBe(200);
    await editor.dispose();

    await signIn(page, "admin");
    await open(page, slug, id, 409);
    await expect(page.getByRole("dialog", { name: "Eddie Editor is editing this article." })).toBeVisible();
    await expectAccessible(page);
    await expect
      .poll(async () => ((await (await admin.get(`/api/${slug}/${id}/lock`)).json()) as { lockedBy: unknown }).lockedBy, { timeout: 90_000, intervals: [2_000] })
      .toBeNull();
    await openHeld(page, slug, id);
  });

  test("the list marks a row someone else is editing", async ({ page, admin }) => {
    const slug = await collection(admin);
    const id = await make(admin, slug);
    const editor = await apiAs(USERS.editor.email);
    const took = await editor.post(`/api/${slug}/${id}/lock`, { data: {} });
    expect(took.status(), await took.text()).toBe(200);
    await signIn(page, "admin");
    await page.goto(`/admin/collections/${slug}/`);
    // Chrome sets the hidden comma apart, being out of flow ("Spring sale , Eddie"); a reader still pauses there.
    const link = page.getByRole("link", { name: /Spring sale.* ?, Eddie Editor is editing$/ });
    await link.focus();
    await expect(link.getByText("Eddie Editor is editing", { exact: true })).toBeVisible();
    await expect(link.locator("svg.icon")).toBeVisible();
    await expectAccessible(page);
    await atNarrow(page);

    // A media library's grid marks the file's tile the same way (P38).
    const files = await collection(admin, { upload: {}, versions: undefined, admin: { hidden: true }, fields: [] });
    const made = await admin.post(`/api/${files}`, {
      multipart: { file: { name: "menu.pdf", mimeType: "application/pdf", buffer: Buffer.from("%PDF-1.4\n%%EOF\n") }, _data: "{}" },
    });
    expect(made.status(), await made.text()).toBe(201);
    const file = ((await made.json()) as { id: string }).id;
    const held = await editor.post(`/api/${files}/${file}/lock`, { data: {} });
    expect(held.status(), await held.text()).toBe(200);
    await page.goto(`/admin/collections/${files}/`);
    const tile = page.getByRole("list", { name: "Locked articles" }).getByRole("link", { name: /menu\.pdf ?, Eddie Editor is editing$/ });
    await tile.focus();
    await expect(tile.getByText("Eddie Editor is editing", { exact: true })).toBeVisible();
    await expect(tile.locator("svg.icon")).toBeVisible();
    await expectAccessible(page);
    await atNarrow(page);
  });

  test("bulk publish with one post held reports it and publishes the others on request", async ({ page, admin }) => {
    const slug = await collection(admin);
    const ids = [await make(admin, slug), await make(admin, slug), await make(admin, slug)];
    const editor = await apiAs(USERS.editor.email);
    const took = await editor.post(`/api/${slug}/${ids[1]}/lock`, { data: {} });
    expect(took.status(), await took.text()).toBe(200);
    const heldTitle = ((await (await admin.get(`/api/${slug}/${ids[1]}?draft=true`)).json()) as { title: string }).title;
    await signIn(page, "admin");
    await page.goto(`/admin/collections/${slug}/`);
    await page.getByRole("checkbox", { name: "Select all on this page" }).check();
    const bar = page.getByRole("region", { name: "Bulk actions" });
    // P16: one batch refused for the lock, and no single publishes behind it.
    const singles: string[] = [];
    page.on("request", (r) => r.method() === "POST" && /\/publish$/.test(r.url()) && singles.push(r.url()));
    const refused = page.waitForResponse((r) => r.url().endsWith("/api/publish-batch"));
    await bar.getByRole("button", { name: "Publish", exact: true }).click();
    expect((await refused).status()).toBe(423);
    await expect(bar.getByRole("status")).toHaveText(`Published 0 locked articles. 1 couldn't be published: ${heldTitle} (Eddie Editor is editing it). 2 not published yet.`);
    const others = bar.getByRole("button", { name: "Publish the others" });
    await expect(others).toBeVisible();
    await expectAccessible(page);
    await atNarrow(page);

    const sent = page.waitForRequest((r) => r.url().endsWith("/api/publish-batch"));
    await others.click();
    expect(((await sent).postDataJSON() as { documents: { id: string }[] }).documents.map((d) => d.id).sort()).toEqual([ids[0], ids[2]].sort());
    // P39: the first refusal stays in the summary.
    await expect(bar.getByRole("status")).toHaveText(`Published 2 locked articles. 1 couldn't be published: ${heldTitle} (Eddie Editor is editing it).`);
    await expect(others).toHaveCount(0);
    expect(singles).toEqual([]);
    const status = async (id: string) => ((await (await admin.get(`/api/${slug}/${id}?draft=true`)).json()) as { status: string }).status;
    expect([await status(ids[0]), await status(ids[1]), await status(ids[2])]).toEqual(["published", "draft", "published"]);
  });

  test("a content type with locking off, and users, open without a lock", async ({ page, admin, newContext }) => {
    const slug = await collection(admin, { lockDocuments: false });
    const id = await make(admin, slug);
    const person = await newUser(admin, "author");
    const takes: string[] = [];
    const watch = (p: Page) => p.on("request", (r) => void (isLockPost(r.url(), r.method()) && takes.push(r.url())));
    await signIn(page, "admin");
    watch(page);
    await page.goto(`/admin/collections/${slug}/${id}/`);
    await expect(title(page)).toBeEditable();
    const other = await browserAs(newContext, USERS.editor);
    watch(other);
    await other.goto(`/admin/collections/${slug}/${id}/`);
    await expect(title(other)).toBeEditable();
    await expect(other.getByRole("dialog")).toHaveCount(0);

    await page.goto(`/admin/collections/users/${person.id}/`);
    await expect(page.getByRole("textbox", { name: /^Name/ })).toHaveValue(person.name);
    await expect(page.getByRole("textbox", { name: /^Name/ })).toBeEditable();
    expect(takes).toEqual([]);
    // The server agrees: neither has a lock to take.
    expect((await admin.post(`/api/${slug}/${id}/lock`, { data: {} })).status()).toBe(404);
    expect((await admin.post(`/api/users/${person.id}/lock`, { data: {} })).status()).toBe(404);
    expect((await admin.delete(`/api/users/${person.id}`)).ok()).toBe(true);
  });
});

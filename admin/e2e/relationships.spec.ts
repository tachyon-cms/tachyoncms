import type { APIRequestContext, Locator, Page } from "@playwright/test";
import { ADMIN, USERS, expect, expectAccessible, signIn, signOut, test, uniqueTitle } from "./fixtures.ts";

// Reviews (schema.json) link to users, topics (one, a live one through filterOptions, up to
// three picks), several kinds at once (subjects), secrets (others read only the public ones),
// and a topic per source row. Topics list their reviews through a join, two at a time.
type Doc = { id: string } & Record<string, unknown>;

async function make(api: APIRequestContext, slug: string, data: Record<string, unknown>): Promise<Doc> {
  const res = await api.post(`/api/${slug}`, { data });
  expect(res.status(), await res.text()).toBe(201);
  return (await res.json()) as Doc;
}
const topic = (api: APIRequestContext, name = uniqueTitle("Topic")) => make(api, "topics", { name });
const stored = async (api: APIRequestContext, slug: string, id: string, draft = false) =>
  (await (await api.get(`/api/${slug}/${id}?depth=0${draft ? "&draft=true" : ""}`)).json()) as Doc;
// The email is the account's, not a profile field, so it can't be filtered on. Page by page:
// every test adds people, so late in a run the seeded ones are past the first hundred.
async function userId(api: APIRequestContext, email: string): Promise<string> {
  for (let page = 1; ; page++) {
    const { docs, hasNextPage } = (await (await api.get(`/api/users?limit=100&depth=0&page=${page}`)).json()) as { docs: Doc[]; hasNextPage: boolean };
    const found = docs.find((d) => d.email === email);
    if (found) return found.id;
    if (!hasNextPage) throw new Error(`no user ${email}`);
  }
}

const combo = (scope: Page | Locator, name: string) => scope.getByRole("combobox", { name, exact: true });
const save = (page: Page) => page.getByRole("button", { name: /^(Save|Create)$/ });
const saved = (page: Page) => page.getByRole("status").filter({ hasText: "Saved." });
// A collection select's options are options too; the search's are in its listbox.
const results = (page: Page) => page.getByRole("listbox").getByRole("option");
const chosen = (page: Page, label: string) => page.getByRole("list", { name: `${label}: chosen` }).getByRole("link");

/** Types `q` into the combobox and picks the option named `name` with the mouse. */
async function pick(page: Page, box: Locator, q: string, name: string) {
  await box.fill(q);
  await results(page).filter({ hasText: new RegExp(`^${name}$`) }).click();
}

test.describe("relationships", { tag: "@cross" }, () => {
  test("pick, search and clear by mouse and keyboard; save and reload", async ({ page, admin }) => {
    const a = await topic(admin);
    const title = uniqueTitle("Review");
    await signIn(page, "admin");
    await page.goto("/admin/collections/reviews/new/");
    await page.getByLabel(/^Title/).fill(title);
    // "Add new" is always there, not only once the field has focus, so nothing below it moves.
    await expect(page.locator('[data-path="topic"]').getByRole("link", { name: /^Add new Topic/ })).toBeVisible();

    // Mouse.
    await pick(page, combo(page, "Topic"), a.name as string, a.name as string);
    await expect(page.getByRole("link", { name: a.name as string })).toHaveAttribute("href", `/admin/collections/topics/${a.id}/`);

    // Keyboard: arrows move through the results, Enter picks, Escape closes.
    const author = combo(page, "Author");
    await author.fill(ADMIN.name);
    await expect(page.getByRole("status").filter({ hasText: /^1 result$/ })).toBeVisible();
    await author.press("ArrowDown");
    const active = await author.getAttribute("aria-activedescendant");
    await expect(page.locator(`[id="${active}"]`)).toHaveText(ADMIN.name);
    await expectAccessible(page);
    await author.press("Enter");
    await expect(author).toHaveAttribute("aria-expanded", "false");
    await expect(page.getByRole("link", { name: ADMIN.name })).toBeVisible();
    await author.fill("zz-nobody-zz");
    await expect(page.getByText("No matches")).toBeVisible();
    await author.press("Escape");
    await expect(author).toHaveAttribute("aria-expanded", "false");

    await save(page).click();
    await expect(page).toHaveURL(/\/reviews\/[0-9a-f-]{36}\/$/);
    const id = /reviews\/([^/]+)\//.exec(page.url())![1];
    const adminId = await userId(admin, ADMIN.email);
    expect(await stored(admin, "reviews", id)).toMatchObject({ topic: a.id, author: adminId });

    await page.reload();
    await expect(page.getByRole("link", { name: a.name as string })).toBeVisible();
    await expect(page.getByRole("link", { name: ADMIN.name })).toBeVisible();
    // Opening is never dirty.
    await expect(save(page)).toBeDisabled();
    await expectAccessible(page);

    // Clear by keyboard.
    await page.getByRole("button", { name: `Remove ${a.name}` }).focus();
    await page.keyboard.press("Enter");
    await save(page).click();
    await expect(saved(page)).toBeVisible();
    expect((await stored(admin, "reviews", id)).topic ?? null).toBeNull();
  });

  test("Editor sees an Author field read-only; Admin can pick", async ({ page, admin }) => {
    const review = await make(admin, "reviews", { title: uniqueTitle("Review"), author: await userId(admin, ADMIN.email) });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/reviews/${review.id}/`);
    const author = page.getByLabel("Author", { exact: true });
    await expect(author).toHaveAttribute("aria-readonly", "true");
    await expect(author).toHaveValue(/^(Ada Admin|A user)$/);
    await expect(combo(page, "Author")).toHaveCount(0);
    // A polymorphic field offers only what this Editor may search: no users.
    await expect(combo(page, "Search in").locator("option")).toHaveText(["Topics", "Articles"]);
    await expectAccessible(page);

    await signOut(page);
    // The app sends itself to sign-in after signing out; a goto that starts first is aborted.
    await expect(page).toHaveURL(/\/admin\/sign-in\//);
    await signIn(page, "admin");
    await page.goto(`/admin/collections/reviews/${review.id}/`);
    await expect(combo(page, "Author")).toBeVisible();
    await pick(page, combo(page, "Author"), USERS.editor.name, USERS.editor.name);
    await save(page).click();
    await expect(saved(page)).toBeVisible();
    expect((await stored(admin, "reviews", review.id)).author).toBe(await userId(admin, USERS.editor.email));
  });

  test("read-only links still open their documents", async ({ page, admin }) => {
    const t = await topic(admin);
    const review = await make(admin, "reviews", { title: uniqueTitle("Review"), topic: t.id });
    await signIn(page, "viewer");
    await page.goto(`/admin/collections/reviews/${review.id}/`);
    const chosenTopic = page.getByRole("group", { name: "Topic", exact: true });
    await expect(chosenTopic.getByRole("link", { name: t.name as string })).toHaveAttribute("href", `/admin/collections/topics/${t.id}/`);
    await expect(chosenTopic.getByRole("button")).toHaveCount(0);
    await expect(combo(page, "Topic")).toHaveCount(0);
    await expect(page.getByRole("group", { name: "Picks" }).getByText("None")).toBeVisible();
    await expectAccessible(page);
  });

  test("polymorphic and hasMany save and reload", async ({ page, admin }) => {
    const [a, b, c] = [await topic(admin), await topic(admin), await topic(admin)];
    const article = await make(admin, "articles", { title: uniqueTitle("Article") });
    // Published: a review has no drafts, so saving it publishes, and a link to a draft would be refused.
    expect((await admin.post(`/api/articles/${article.id}/publish`)).status()).toBe(200);
    const review = await make(admin, "reviews", { title: uniqueTitle("Review") });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/reviews/${review.id}/`);

    // Several kinds: the collection first, then the search.
    const subjects = combo(page, "Subjects");
    await combo(page, "Search in").selectOption({ label: "Topics" });
    await pick(page, subjects, a.name as string, a.name as string);
    await combo(page, "Search in").selectOption({ label: "Articles" });
    await pick(page, subjects, article.title as string, article.title as string);
    await expect(chosen(page, "Subjects")).toHaveText([a.name as string, article.title as string]);

    // Many, in order, at most three.
    const picks = combo(page, "Picks");
    for (const t of [a, b, c]) await pick(page, picks, t.name as string, t.name as string);
    await expect(picks).toHaveAttribute("aria-readonly", "true");
    await expect(page.getByText("(at most 3)")).toBeVisible();
    // Keyboard reorder keeps focus on the moved one.
    const list = page.getByRole("list", { name: "Picks: chosen" });
    await list.getByRole("button", { name: `Move ${a.name} down` }).focus();
    await page.keyboard.press("Enter");
    await expect(chosen(page, "Picks")).toHaveText([b.name as string, a.name as string, c.name as string]);
    await expect(list.getByRole("button", { name: `Move ${a.name} down` })).toBeFocused();
    // Drag the last to the top by its handle.
    const handle = list.locator("li").nth(2).locator(".handle");
    const top = (await list.locator("li").nth(0).boundingBox())!;
    const from = (await handle.boundingBox())!;
    await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
    await page.mouse.down();
    await page.mouse.move(from.x + from.width / 2, top.y + top.height / 4, { steps: 8 });
    await page.mouse.up();
    await expect(chosen(page, "Picks")).toHaveText([c.name as string, b.name as string, a.name as string]);
    await list.getByRole("button", { name: `Remove ${b.name}` }).click();
    await expect(picks).not.toHaveAttribute("aria-readonly", "true");
    await expectAccessible(page);

    await save(page).click();
    await expect(saved(page)).toBeVisible();
    expect(await stored(admin, "reviews", review.id)).toMatchObject({
      picks: [c.id, a.id],
      subjects: [
        { relationTo: "topics", value: a.id },
        { relationTo: "articles", value: article.id },
      ],
    });
    await page.reload();
    await expect(chosen(page, "Picks")).toHaveText([c.name as string, a.name as string]);
    await expect(chosen(page, "Subjects")).toHaveText([a.name as string, article.title as string]);
    await expect(save(page)).toBeDisabled();
  });

  // Only those who manage schemas get a link's filterOptions with the schema (`shown_schema`),
  // so the search asks the server to apply it (`linkedFrom`): an Editor is offered only what
  // the save will take, as an Admin is.
  for (const role of ["admin", "editor"] as const)
    test(`filterOptions is honoured for an ${role === "admin" ? "Admin" : "Editor"}`, async ({ page, admin }) => {
      const mark = uniqueTitle("x").split(" ")[1];
      await topic(admin, `Live ${mark}`);
      await topic(admin, `Dead ${mark}`);
      const review = await make(admin, "reviews", { title: uniqueTitle("Review") });
      await signIn(page, role);
      await page.goto(`/admin/collections/reviews/${review.id}/`);
      const searched = page.waitForRequest((r) => r.url().includes("linkedFrom=reviews.liveTopic"));
      await combo(page, "Live topic").fill(mark);
      await searched;
      await expect(results(page)).toHaveText([`Live ${mark}`]);
      await combo(page, "Topic").fill(mark);
      await expect(results(page)).toHaveCount(2);
    });

  /** A topic the "Live topic" search offers, which stops fitting once picked. */
  async function goesDead(api: APIRequestContext, page: Page, mark: string) {
    const live = await topic(api, `Live ${mark}`);
    await pick(page, combo(page, "Live topic"), mark, live.name as string);
    expect((await api.patch(`/api/topics/${live.id}`, { data: { name: `Dead ${mark}` } })).status()).toBe(200);
  }

  test("a link the field can't take is named neutrally, not as a draft", async ({ page, admin }) => {
    const mark = uniqueTitle("x").split(" ")[1];
    const review = await make(admin, "reviews", { title: uniqueTitle("Review") });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/reviews/${review.id}/`);
    await goesDead(admin, page, mark);
    await save(page).click();
    const message = "Live topic links to a document it can't take: one in the Trash, not published, or outside what the field allows";
    await expect(page.locator(".summary").getByRole("link", { name: message })).toBeVisible();
    await expect(page.locator(".field-error").filter({ hasText: message })).toBeVisible();
    await expect(page.getByText(/draft that isn't published/)).toHaveCount(0);
    expect((await stored(admin, "reviews", review.id)).liveTopic ?? null).toBeNull();
  });

  // The server won't trash a document something links to, so the refused link here is one
  // that left the field's filterOptions after it was picked; it gets the same answer as one in
  // the Trash.
  test("Publish names a refused link neutrally too, even when the save before it is refused", async ({ page, admin }) => {
    const mark = uniqueTitle("x").split(" ")[1];
    const doc = await make(admin, "articles", { title: uniqueTitle("Article") });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/articles/${doc.id}/`);
    // Dirty, so Publish saves the draft first, and that save is what's refused.
    await goesDead(admin, page, mark);
    await page.getByRole("group", { name: "Publish", exact: true }).getByRole("button", { name: "Publish", exact: true }).click();
    const message = "Live topic links to a document it can't take: one in the Trash, not published, or outside what the field allows";
    await expect(page.locator(".summary").getByRole("link", { name: message })).toBeVisible();
    await expect(page.getByText(/draft that isn't published/)).toHaveCount(0);
  });

  test("a title that can't be searched says so, lists the newest first, and finds an id", async ({ page, admin }) => {
    const made = [];
    for (const points of [101, 102, 103]) made.push(await make(admin, "scores", { points }));
    const review = await make(admin, "reviews", { title: uniqueTitle("Review") });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/reviews/${review.id}/`);
    const box = combo(page, "Score");
    await expect(page.getByText("Titles of Scores can't be searched; showing the newest 10.")).toBeVisible();
    await box.press("ArrowDown");
    // Other tests make scores too, but none after these three, in this test's own order.
    await expect(results(page).first()).toHaveText("103");
    await expect(results(page).nth(1)).toHaveText("102");
    await box.press("Escape");
    await box.fill(made[0].id);
    await expect(results(page)).toHaveText(["101"]);
    await results(page).click();
    await expect(page.getByRole("link", { name: "101" })).toBeVisible();
  });

  test("join table pages", async ({ page, admin }) => {
    const t = await topic(admin);
    const titles = [];
    for (let i = 0; i < 3; i++) {
      const title = uniqueTitle(`Review ${i}`);
      titles.push(title);
      await make(admin, "reviews", { title, topic: t.id });
    }
    await signIn(page, "editor");
    // Hidden on create: nothing links to a new document yet.
    await page.goto("/admin/collections/topics/new/");
    await expect(page.getByLabel(/^Name/)).toBeVisible();
    await expect(page.getByRole("table", { name: "Reviews" })).toHaveCount(0);

    await page.goto(`/admin/collections/topics/${t.id}/`);
    const table = page.getByRole("table", { name: "Reviews" });
    await expect(table.getByRole("link")).toHaveCount(2);
    await expectAccessible(page);
    await page.getByRole("button", { name: "Next page" }).click();
    await expect(page.getByText("Page 2")).toBeVisible();
    await expect(table.getByRole("link")).toHaveCount(1);
    await expect(page.getByRole("button", { name: "Next page" })).toBeDisabled();
    // Each title opens its document.
    const seen = await table.getByRole("link").textContent();
    expect(titles).toContain(seen);
    await table.getByRole("link").click();
    await expect(page.getByRole("heading", { level: 1, name: seen! })).toBeVisible();
  });

  test("a relationship inside a row", async ({ page, admin }) => {
    const t = await topic(admin);
    const review = await make(admin, "reviews", { title: uniqueTitle("Review") });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/reviews/${review.id}/`);
    const sources = page.getByRole("group", { name: "Sources" });
    await sources.getByRole("button", { name: "Add row" }).click();
    await sources.getByLabel("Note").fill("first");
    await pick(page, combo(sources, "Topic"), t.name as string, t.name as string);
    await save(page).click();
    await expect(saved(page)).toBeVisible();
    expect((await stored(admin, "reviews", review.id)).sources).toMatchObject([{ note: "first", topic: t.id }]);
    await page.reload();
    await expect(sources.getByRole("link", { name: t.name as string })).toBeVisible();
    await expect(save(page)).toBeDisabled();
    await sources.getByRole("button", { name: `Remove ${t.name}` }).click();
    await save(page).click();
    await expect(saved(page)).toBeVisible();
    const [row] = (await stored(admin, "reviews", review.id)).sources as Doc[];
    expect([row.note, row.topic ?? null]).toEqual(["first", null]);
  });

  test("a picked link autosaves", async ({ page, admin }) => {
    const t = await topic(admin);
    const article = await make(admin, "articles", { title: uniqueTitle("Article") });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/articles/${article.id}/`);
    await pick(page, combo(page, "Topic"), t.name as string, t.name as string);
    await expect(page.getByText(/\(autosaved\)$/)).toBeVisible({ timeout: 10_000 });
    expect((await stored(admin, "articles", article.id, true)).topic).toBe(t.id);
  });

  test("what the caller can't read is neither offered nor named", async ({ page, admin }) => {
    const mark = uniqueTitle("x").split(" ")[1];
    const open = await make(admin, "secrets", { name: `Open ${mark}`, visibility: "public" });
    const shut = await make(admin, "secrets", { name: `Shut ${mark}`, visibility: "private" });
    const review = await make(admin, "reviews", { title: uniqueTitle("Review"), secret: shut.id });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/reviews/${review.id}/`);
    // Linked, but hidden from them by its read rule: no title, no link.
    const secret = page.getByRole("list", { name: "Secret: chosen" });
    await expect(secret).toHaveText("(no access)");
    await expect(secret.getByRole("link")).toHaveCount(0);
    await expect(page.getByText(shut.name as string)).toHaveCount(0);
    // A search finds only what they may read.
    await combo(page, "Secret").fill(mark);
    await expect(results(page)).toHaveText([open.name as string]);
    await expectAccessible(page);
  });
});

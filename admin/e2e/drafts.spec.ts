import { readFileSync } from "node:fs";
import type { APIRequestContext, Page } from "@playwright/test";
import { expect, expectAccessible, signIn, test, uniqueTitle, withoutAutosave } from "./fixtures.ts";

// A zone far from UTC, so a time sent unconverted would show.
test.use({ timezoneId: "Pacific/Auckland" });

const box = (page: Page) => page.getByRole("group", { name: "Publish", exact: true });
const button = (page: Page, name: string) => box(page).getByRole("button", { name, exact: true });
const statusLine = (page: Page) => box(page).locator("p").filter({ hasText: /^Status:/ });

/** An article saved as a draft through the API, and its edit screen's address. */
async function newArticle(api: APIRequestContext, data: Record<string, unknown> = {}) {
  const title = uniqueTitle("Draft");
  const res = await api.post("/api/articles", { data: { title, ...data } });
  expect(res.status(), await res.text()).toBe(201);
  const { id } = (await res.json()) as { id: string };
  return { id, title, href: `/admin/collections/articles/${id}/` };
}

const stored = async (api: APIRequestContext, id: string) =>
  (await (await api.get(`/api/articles/${id}?draft=true`)).json()) as { status: string; title: string; updatedAt: string };

test.describe("drafts", { tag: "@cross" }, () => {
  test("publish, unpublish, schedule and cancel; status line with unpublished changes", async ({ page, admin }) => {
    await withoutAutosave(page);
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(statusLine(page)).toHaveText("Status: Draft");
    await expect(box(page).getByText("Publish: Immediately")).toBeVisible();
    await expectAccessible(page);

    await button(page, "Publish").click();
    await expect(statusLine(page)).toHaveText("Status: Published");
    expect((await stored(admin, doc.id)).status).toBe("published");
    await expect(button(page, "Update")).toBeDisabled();
    await expect(button(page, "Save draft")).toBeDisabled();

    // A draft save leaves the published copy as it was, and the box says so.
    await page.getByLabel("Title").fill(`${doc.title} edited`);
    await expect(button(page, "Update")).toBeEnabled();
    await button(page, "Save draft").click();
    await expect(statusLine(page)).toHaveText("Status: Published, with unpublished changes");
    await expect(button(page, "Publish changes")).toBeVisible();
    expect(((await (await admin.get(`/api/articles/${doc.id}`)).json()) as { title: string }).title).toBe(doc.title);
    await expectAccessible(page);

    await button(page, "Publish changes").click();
    await expect(statusLine(page)).toHaveText("Status: Published");
    expect(((await (await admin.get(`/api/articles/${doc.id}`)).json()) as { title: string }).title).toBe(`${doc.title} edited`);

    // Every write moved updatedAt; a save after them all still goes through on its precondition.
    await page.getByLabel("Title").fill(`${doc.title} again`);
    await button(page, "Update").click();
    await expect(button(page, "Update")).toBeDisabled();
    await expect(statusLine(page)).toHaveText("Status: Published");
    expect(((await (await admin.get(`/api/articles/${doc.id}`)).json()) as { title: string }).title).toBe(`${doc.title} again`);

    const asked: string[] = [];
    page.once("dialog", (d) => {
      asked.push(d.message());
      void d.accept();
    });
    await button(page, "Unpublish").click();
    await expect(statusLine(page)).toHaveText("Status: Draft");
    await expect(statusLine(page)).toBeFocused();
    expect(asked).toEqual([`Unpublish “${doc.title} again”? It will no longer be on the site.`]);
    expect((await admin.get(`/api/articles/${doc.id}`)).status()).toBe(404);

    // Close puts focus back on the button that opened the picker.
    await button(page, "Edit publish time").click();
    await button(page, "Close").click();
    await expect(button(page, "Edit publish time")).toBeFocused();

    // Schedule: picked in the browser's zone, sent as UTC.
    await button(page, "Edit publish time").click();
    const publishOn = box(page).getByRole("group", { name: "Publish on", exact: true });
    await expect(publishOn.getByText("Pacific/Auckland")).toBeVisible();
    await publishOn.getByLabel("Date").fill("2030-12-06");
    await publishOn.getByLabel("Time").fill("09:00");
    await expect(button(page, "Publish")).toHaveCount(0);
    await expectAccessible(page);
    await button(page, "Schedule").click();
    await expect(statusLine(page)).toHaveText("Status: Scheduled");
    await expect(button(page, "Edit publish time")).toBeFocused();
    // WebKit's Intl joins the date and the time with "at".
    await expect(box(page).getByText(/^Scheduled for Dec 6, 2030(,| at) 9:00\sAM GMT\+13 /)).toBeVisible();
    expect(await (await admin.get(`/api/articles/${doc.id}/schedule`)).json()).toEqual({ publishAt: "2030-12-05T20:00:00Z", unpublishAt: null });
    await expect(button(page, "Publish now")).toBeVisible();

    // The scheduled publish ships the draft as it was, so a later save says it waits.
    await page.getByLabel("Title").fill(`${doc.title} later`);
    await button(page, "Save draft").click();
    await expect(box(page).getByText("Changes since scheduling will wait for the next publish.")).toBeVisible();
    await expectAccessible(page);

    // And it survives a reload, read from the server. A reload whose old page's release hasn't
    // landed finds the lock held by "another tab" [B2]: always so in WebKit with a route set,
    // which drops a keepalive request sent on unload.
    const took = page.waitForResponse((r) => r.request().method() === "POST" && r.url().endsWith(`/api/articles/${doc.id}/lock`));
    await page.reload();
    if ((await took).status() === 409) await page.getByRole("dialog", { name: "You're editing this in another tab." }).getByRole("button", { name: "Edit here" }).click();
    await expect(statusLine(page)).toHaveText("Status: Scheduled");

    await button(page, "Cancel the schedule").click();
    await expect(statusLine(page)).toHaveText("Status: Draft");
    await expect(statusLine(page)).toBeFocused();
    expect(await (await admin.get(`/api/articles/${doc.id}/schedule`)).json()).toEqual({ publishAt: null, unpublishAt: null });
  });

  test("Publish now publishes and drops the pending publish", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    const times = { publishAt: "2030-01-01T00:00:00Z", unpublishAt: "2031-01-01T00:00:00Z" };
    const res = await admin.put(`/api/articles/${doc.id}/schedule`, { data: times });
    expect(res.status(), await res.text()).toBe(200);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(statusLine(page)).toHaveText("Status: Scheduled");
    await button(page, "Publish now").click();
    await expect(statusLine(page)).toHaveText("Status: Published");
    // Gone once the pending publish is dropped, after the publish itself.
    await expect(button(page, "Cancel the schedule")).toHaveCount(0);
    // The unpublish time set beside it stays.
    await expect(box(page).getByText(/^Unpublish on Jan 1, 2031/)).toBeVisible();
    expect(await (await admin.get(`/api/articles/${doc.id}/schedule`)).json()).toEqual({ publishAt: null, unpublishAt: times.unpublishAt });
    expect((await stored(admin, doc.id)).status).toBe("published");
  });

  test("a new document publishes from the create screen", async ({ page, admin }) => {
    const title = uniqueTitle("Fresh");
    await signIn(page, "editor");
    await page.goto("/admin/collections/articles/new/");
    await expect(button(page, "Save draft")).toBeVisible();
    await page.getByLabel("Title").fill(title);
    await button(page, "Publish").click();
    await expect(page).toHaveURL(/\/admin\/collections\/articles\/[0-9a-f-]{36}\/$/);
    await expect(statusLine(page)).toHaveText("Status: Published");
    await expect(page.getByRole("status").filter({ hasText: "Published." })).toBeVisible();
    const id = /articles\/([^/]+)\//.exec(page.url())![1];
    expect((await stored(admin, id)).status).toBe("published");
  });

  test("missing link lists the field", async ({ page, admin }) => {
    const target = await newArticle(admin);
    const doc = await newArticle(admin, { related: target.id });
    await signIn(page, "editor");
    await page.goto(doc.href);
    await button(page, "Publish").click();
    await expect(page.getByRole("heading", { name: /to fix/ })).toBeVisible();
    // Listed in the summary, and said on the field itself.
    await expect(page.locator(".summary").getByRole("link", { name: "Related links to a document it can't take: one in the Trash, not published, or outside what the field allows" })).toBeVisible();
    await expect(page.locator(".field-error").filter({ hasText: "Related links to a document it can't take: one in the Trash, not published, or outside what the field allows" })).toBeVisible();
    await expect(statusLine(page)).toHaveText("Status: Draft");
    expect((await admin.get(`/api/articles/${doc.id}`)).status()).toBe(404);
    await expectAccessible(page);
  });

  test("Unpublish saves what was typed first", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    expect((await admin.post(`/api/articles/${doc.id}/publish`)).status()).toBe(200);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(statusLine(page)).toHaveText("Status: Published");
    await page.getByLabel("Title").fill(`${doc.title} typed`);
    page.once("dialog", (d) => void d.accept());
    await button(page, "Unpublish").click();
    await expect(statusLine(page)).toHaveText("Status: Draft");
    await expect(page.getByLabel("Title")).toHaveValue(`${doc.title} typed`);
    expect((await stored(admin, doc.id)).title).toBe(`${doc.title} typed`);
    await expect(button(page, "Save draft")).toBeDisabled();
  });

  test("a schedule that couldn't be read is said, and Publish reads it first", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    expect((await admin.put(`/api/articles/${doc.id}/schedule`, { data: { publishAt: "2030-01-01T00:00:00Z" } })).status()).toBe(200);
    const path = `**/api/articles/${doc.id}/schedule`;
    await page.route(path, (route) => (route.request().method() === "GET" ? route.abort() : route.fallback()));
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(box(page).getByText("Couldn't check the schedule; reload to see it.")).toBeVisible();
    // The status comes from the document, so the pending publish still shows.
    await expect(statusLine(page)).toHaveText("Status: Scheduled");
    // Still unreadable: nothing is published blind.
    await button(page, "Publish now").click();
    await expect(box(page).getByRole("alert")).toBeVisible();
    expect((await stored(admin, doc.id)).status).toBe("scheduled");
    // Readable again: Publish finds the pending publish and drops it.
    await page.unroute(path);
    await button(page, "Publish now").click();
    await expect(statusLine(page)).toHaveText("Status: Published");
    await expect(box(page).getByText("Couldn't check the schedule; reload to see it.")).toHaveCount(0);
    await expect(button(page, "Cancel the schedule")).toHaveCount(0);
    expect(await (await admin.get(`/api/articles/${doc.id}/schedule`)).json()).toEqual({ publishAt: null, unpublishAt: null });
  });

  test("picked times are checked before anything is sent", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await button(page, "Edit publish time").click();
    const publishOn = box(page).getByRole("group", { name: "Publish on", exact: true });
    const unpublishOn = box(page).getByRole("group", { name: "Unpublish on (optional)", exact: true });
    await publishOn.getByLabel("Date").fill("2001-01-01");
    await publishOn.getByLabel("Time").fill("09:00");
    await expect(box(page).getByText("Publish on must be in the future")).toBeVisible();
    await expect(button(page, "Publish")).toBeDisabled();
    await publishOn.getByLabel("Date").fill("");
    await expect(box(page).getByText("Publish on needs a date too")).toBeVisible();
    await expect(button(page, "Publish")).toBeDisabled();
    await publishOn.getByLabel("Date").fill("2030-12-06");
    await unpublishOn.getByLabel("Date").fill("2030-12-05");
    await unpublishOn.getByLabel("Time").fill("09:00");
    await expect(box(page).getByText("Unpublish on must be after the publish time")).toBeVisible();
    await expect(button(page, "Schedule")).toBeDisabled();
    await expectAccessible(page);

    // An unpublish time alone goes with the publish.
    await publishOn.getByLabel("Time").fill("");
    await publishOn.getByLabel("Date").fill("");
    await expect(button(page, "Publish")).toBeEnabled();
    await button(page, "Publish").click();
    await expect(statusLine(page)).toHaveText("Status: Published");
    // Drawn once the server has it.
    await expect(box(page).getByText(/^Unpublish on Dec 5, 2030(,| at) 9:00\sAM GMT\+13$/)).toBeVisible();
    expect(await (await admin.get(`/api/articles/${doc.id}/schedule`)).json()).toEqual({ publishAt: null, unpublishAt: "2030-12-04T20:00:00Z" });
  });

  test("typing while a schedule is sent keeps the typing and the schedule", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    await page.route(`**/api/articles/${doc.id}/schedule`, async (route) => {
      if (route.request().method() === "PUT") await held;
      await route.fallback();
    });
    await button(page, "Edit publish time").click();
    const publishOn = box(page).getByRole("group", { name: "Publish on", exact: true });
    await publishOn.getByLabel("Date").fill("2030-12-06");
    await publishOn.getByLabel("Time").fill("09:00");
    await button(page, "Schedule").click();
    await page.getByLabel("Title").fill(`${doc.title} meanwhile`);
    release();
    await expect(statusLine(page)).toHaveText("Status: Scheduled");
    await expect(box(page).getByRole("alert")).toHaveCount(0);
    await expect(page.getByLabel("Title")).toHaveValue(`${doc.title} meanwhile`);
    await expect(button(page, "Save draft")).toBeEnabled();
  });

  test("Unpublish reads the schedule again, and says it cancels a pending publish", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    expect((await admin.post(`/api/articles/${doc.id}/publish`)).status()).toBe(200);
    expect((await admin.put(`/api/articles/${doc.id}/schedule`, { data: { publishAt: "2030-01-01T00:00:00Z" } })).status()).toBe(200);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(box(page).getByText(/^Scheduled for Jan 1, 2030/)).toBeVisible();
    const asked: string[] = [];
    page.once("dialog", (d) => {
      asked.push(d.message());
      void d.accept();
    });
    await button(page, "Unpublish").click();
    await expect(statusLine(page)).toHaveText("Status: Draft");
    expect(asked[0]).toMatch(/It will no longer be on the site\. Unpublishing also cancels the publish scheduled for Jan 1, 2030(,| at) 1:00\sPM GMT\+13\.$/);
    await expect(box(page).getByText(/^Scheduled for/)).toHaveCount(0);
    await expect(box(page).getByText("Publish: Immediately")).toBeVisible();
    expect(await (await admin.get(`/api/articles/${doc.id}/schedule`)).json()).toEqual({ publishAt: null, unpublishAt: null });
  });

  test("Schedule reads an unknown schedule first, and refuses blind", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    expect((await admin.put(`/api/articles/${doc.id}/schedule`, { data: { unpublishAt: "2031-01-01T00:00:00Z" } })).status()).toBe(200);
    await page.route(`**/api/articles/${doc.id}/schedule`, (route) => (route.request().method() === "GET" ? route.abort() : route.fallback()));
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(box(page).getByText("Couldn't check the schedule; reload to see it.")).toBeVisible();
    await button(page, "Edit publish time").click();
    const publishOn = box(page).getByRole("group", { name: "Publish on", exact: true });
    await publishOn.getByLabel("Date").fill("2030-12-06");
    await publishOn.getByLabel("Time").fill("09:00");
    await button(page, "Schedule").click();
    await expect(box(page).getByRole("alert")).toBeVisible();
    expect(await (await admin.get(`/api/articles/${doc.id}/schedule`)).json()).toEqual({ publishAt: null, unpublishAt: "2031-01-01T00:00:00Z" });
  });

  test("a time the server refuses shows under its own input", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await page.route(`**/api/articles/${doc.id}/schedule`, (route) =>
      route.request().method() === "PUT"
        ? route.fulfill({
            status: 422,
            contentType: "application/problem+json",
            body: JSON.stringify({ title: "Validation failed", status: 422, errors: [{ path: "unpublishAt", message: "must be after publishAt" }] }),
          })
        : route.fallback(),
    );
    await button(page, "Edit publish time").click();
    const publishOn = box(page).getByRole("group", { name: "Publish on", exact: true });
    await publishOn.getByLabel("Date").fill("2030-12-06");
    await publishOn.getByLabel("Time").fill("09:00");
    await button(page, "Schedule").click();
    // Under its own field, which names it as what describes the field.
    const message = box(page).getByText("Unpublish on must be after publishAt");
    await expect(message).toBeVisible();
    const describedBy = await box(page).getByRole("group", { name: "Unpublish on (optional)", exact: true }).getAttribute("aria-describedby");
    expect(describedBy?.split(" ")).toContain(await message.locator("..").getAttribute("id"));
  });

  test("a schedule that can't be read after Unpublish isn't shown as it was", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    expect((await admin.post(`/api/articles/${doc.id}/publish`)).status()).toBe(200);
    expect((await admin.put(`/api/articles/${doc.id}/schedule`, { data: { publishAt: "2030-01-01T00:00:00Z" } })).status()).toBe(200);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(box(page).getByText(/^Scheduled for Jan 1, 2030/)).toBeVisible();
    await page.route(`**/api/articles/${doc.id}/schedule`, (route) => (route.request().method() === "GET" ? route.abort() : route.fallback()));
    page.once("dialog", (d) => void d.accept());
    await button(page, "Unpublish").click();
    await expect(box(page).getByText("Couldn't check the schedule; reload to see it.")).toBeVisible();
    await expect(box(page).getByText(/^Scheduled for/)).toHaveCount(0);
  });
});

// Articles autosave 2 s after the last change (schema.json).
const INTERVAL = 2000;
const autosaved = (page: Page) => box(page).getByText(/^Saved \d{1,2}:\d{2}\s?[AP]M \(autosaved\)$/);
// Writes to the articles, not the lock's take and renews, which change no document.
const articleWrites = (page: Page, id?: string) => {
  const seen: string[] = [];
  page.on("request", (r) => {
    const url = new URL(r.url());
    if (["PATCH", "POST"].includes(r.method()) && !url.pathname.endsWith("/lock") && url.pathname.startsWith(`/api/articles${id ? `/${id}` : ""}`)) seen.push(`${r.method()} ${url.pathname}${url.search}`);
  });
  return seen;
};

test.describe("autosave", { tag: "@cross" }, () => {
  test("opening a post and waiting three intervals writes nothing", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    const writes = articleWrites(page);
    await page.goto(doc.href);
    await expect(statusLine(page)).toHaveText("Status: Draft");
    await page.waitForTimeout(3 * INTERVAL + 500);
    expect(writes).toEqual([]);
  });

  // Moving the caret is no change, even at the end of a mark TipTap could "exit" by typing.
  for (const name of ["code-with-marks", "links"])
    test(`moving through ${name} rich text for three intervals writes nothing`, async ({ page, admin }) => {
      const target = await newArticle(admin);
      // The fixture's document link points at a collection this schema hasn't; aim it at an article.
      const text = readFileSync(new URL(`../src/lib/richtext/fixtures/${name}.json`, import.meta.url), "utf8")
        .replaceAll('"relationTo": "posts"', '"relationTo": "articles"')
        .replaceAll("0199d5c4-0000-7000-8000-0000000000a1", target.id);
      const doc = await newArticle(admin, { body: (JSON.parse(text) as { stored: unknown }).stored });
      await signIn(page, "editor");
      const writes = articleWrites(page);
      await page.goto(doc.href);
      await expect(statusLine(page)).toHaveText("Status: Draft");
      const body = page.getByRole("textbox", { name: "Body" });
      await body.click();
      for (const key of ["End", "ArrowRight", "ArrowRight", "Home", "ArrowLeft", "ArrowDown", "ArrowUp", "End", "ArrowRight"]) await page.keyboard.press(key);
      await page.waitForTimeout(3 * INTERVAL + 500);
      expect(writes).toEqual([]);
    });

  test("autosave status line", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    const writes = articleWrites(page, doc.id);
    await page.getByLabel("Title").fill(`${doc.title} auto`);
    await expect(autosaved(page)).toBeVisible({ timeout: INTERVAL + 5000 });
    expect(writes).toEqual([`PATCH /api/articles/${doc.id}?autosave=true`]);
    expect((await stored(admin, doc.id)).title).toBe(`${doc.title} auto`);
    // An autosave never publishes.
    expect((await admin.get(`/api/articles/${doc.id}`)).status()).toBe(404);
    await expectAccessible(page);
  });

  test("typing during an autosave keeps every keystroke", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    let first = true;
    await page.route(`**/api/articles/${doc.id}?autosave=true`, async (route) => {
      if (first) {
        first = false;
        await held;
      }
      await route.fallback();
    });
    const title = page.getByLabel("Title");
    await title.fill(`${doc.title} one`);
    await expect(box(page).getByText("Saving…")).toBeVisible({ timeout: INTERVAL + 5000 });
    await title.pressSequentially(" two");
    release();
    await expect(autosaved(page)).toBeVisible({ timeout: 2 * INTERVAL + 5000 });
    await expect(title).toHaveValue(`${doc.title} one two`);
    await expect.poll(async () => (await stored(admin, doc.id)).title, { timeout: 2 * INTERVAL + 5000 }).toBe(`${doc.title} one two`);
    await expect(button(page, "Save draft")).toBeDisabled();
  });

  test("autosave and a manual save take turns", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    const statuses: number[] = [];
    page.on("response", (r) => {
      if (r.url().includes(`/api/articles/${doc.id}`) && r.request().method() === "PATCH") statuses.push(r.status());
    });
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    await page.route(`**/api/articles/${doc.id}?autosave=true`, async (route) => {
      await held;
      await route.fallback();
    });
    const title = page.getByLabel("Title");
    await title.fill(`${doc.title} auto`);
    await expect(box(page).getByText("Saving…")).toBeVisible({ timeout: INTERVAL + 5000 });
    await title.fill(`${doc.title} manual`);
    await button(page, "Save draft").click();
    release();
    await expect(page.getByRole("status").filter({ hasText: "Saved." })).toBeVisible();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(box(page).getByRole("alert")).toHaveCount(0);
    expect(statuses.every((s) => s === 200)).toBe(true);
    expect((await stored(admin, doc.id)).title).toBe(`${doc.title} manual`);
  });

  test("network loss during autosave keeps the form and doesn't retry by itself", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    const writes = articleWrites(page, doc.id);
    await page.route(`**/api/articles/${doc.id}?autosave=true`, (route) => route.abort());
    await page.getByLabel("Title").fill(`${doc.title} offline`);
    await expect(box(page).getByText(/^Autosave failed: /)).toBeVisible({ timeout: INTERVAL + 5000 });
    await expectAccessible(page);
    await page.waitForTimeout(2 * INTERVAL + 500);
    expect(writes).toHaveLength(1);
    await expect(page.getByLabel("Title")).toHaveValue(`${doc.title} offline`);
    await expect(button(page, "Save draft")).toBeEnabled();
    await page.unrouteAll();
    await box(page).getByRole("button", { name: "Try again" }).click();
    await expect(autosaved(page)).toBeVisible();
    expect((await stored(admin, doc.id)).title).toBe(`${doc.title} offline`);
  });

  test("leaving flushes a pending autosave first, and asks when it can't land", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await page.getByLabel("Title").fill(`${doc.title} left`);
    await page.locator("main .crumb a").click();
    await expect(page).toHaveURL(/\/collections\/articles\/$/);
    expect((await stored(admin, doc.id)).title).toBe(`${doc.title} left`);

    await page.goto(doc.href);
    await page.route(`**/api/articles/${doc.id}?autosave=true`, (route) => route.abort());
    await page.getByLabel("Title").fill(`${doc.title} stuck`);
    const asked: string[] = [];
    page.once("dialog", (d) => {
      asked.push(d.message());
      void d.dismiss();
    });
    await page.locator("main .crumb a").click();
    await expect.poll(() => asked).toEqual(["Leave without saving? Your changes will be lost."]);
    await expect(page).toHaveURL(new RegExp(`${doc.id}/$`));
    await expect(page.getByLabel("Title")).toHaveValue(`${doc.title} stuck`);
  });

  test("a new article's first autosave makes it, and the screen stays", async ({ page, admin }) => {
    const name = uniqueTitle("Typed");
    await signIn(page, "editor");
    await page.goto("/admin/collections/articles/new/");
    const writes = articleWrites(page);
    const title = page.getByLabel("Title");
    await title.fill(name);
    await expect(page).toHaveURL(/\/admin\/collections\/articles\/[0-9a-f-]{36}\/$/, { timeout: INTERVAL + 5000 });
    await expect(title).toBeFocused();
    const id = /articles\/([^/]+)\//.exec(page.url())![1];
    await title.pressSequentially(" more");
    await expect.poll(async () => (await stored(admin, id)).title, { timeout: 2 * INTERVAL + 5000 }).toBe(`${name} more`);
    expect(writes).toEqual(["POST /api/articles", `PATCH /api/articles/${id}?autosave=true`]);
    await expect(page.getByRole("heading", { level: 1, name: `${name} more` })).toBeVisible();
  });
});

/** A page made through the API, and its edit screen's address. */
/** A page in a collection that doesn't lock (schema.json), so a second tab of the same account
 * can save over it: the stale check is what's under test here, not the lock. */
async function newPage(api: APIRequestContext) {
  const title = uniqueTitle("Page");
  const res = await api.post("/api/notes_unlocked", { data: { title } });
  expect(res.status(), await res.text()).toBe(201);
  const { id } = (await res.json()) as { id: string };
  return { id, title, href: `/admin/collections/notes_unlocked/${id}/` };
}

test.describe("stale", { tag: "@cross" }, () => {
  const dialog = (page: Page) => page.getByRole("dialog", { name: "Changed since you opened it" });

  /** A page open here, then saved from a second tab of the same account. */
  async function savedElsewhere(page: Page, admin: APIRequestContext, newContext: () => Promise<import("@playwright/test").BrowserContext>) {
    const doc = await newPage(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    const other = await (await newContext()).newPage();
    await signIn(other, "editor");
    await other.goto(doc.href);
    await other.getByLabel("Title").fill(`${doc.title} theirs`);
    await other.getByRole("button", { name: "Save", exact: true }).click();
    await expect(other.getByRole("status").filter({ hasText: "Saved." })).toBeVisible();
    await page.getByLabel("Title").fill(`${doc.title} mine`);
    // By keyboard, so the button holds focus in every browser (Safari doesn't focus on click).
    await page.getByRole("button", { name: "Save", exact: true }).focus();
    await page.keyboard.press("Enter");
    await expect(dialog(page)).toBeVisible();
    return doc;
  }
  const title = async (api: APIRequestContext, id: string) => ((await (await api.get(`/api/notes_unlocked/${id}`)).json()) as { title: string }).title;

  test("a second context saves first → dialog; Save my changes", async ({ page, admin, newContext }) => {
    const doc = await savedElsewhere(page, admin, newContext);
    await expect(dialog(page)).toContainText("This page changed since you opened it, possibly in another tab or by a scheduled publish.");
    await expect(dialog(page).getByRole("listitem")).toHaveText(["Title"]);
    // Both changed Title: mine replaces theirs, and the dialog says so.
    await expect(dialog(page)).toContainText("Saving replaces their Title with yours.");
    await expect(dialog(page)).not.toContainText("stay.");
    // The choice that loses nothing takes focus first.
    await expect(dialog(page).getByRole("button", { name: "Keep editing" })).toBeFocused();
    await expectAccessible(page);
    await dialog(page).getByRole("button", { name: "Save my changes" }).click();
    await expect(dialog(page)).toHaveCount(0);
    await expect(page.getByRole("status").filter({ hasText: "Saved." })).toBeVisible();
    expect(await title(admin, doc.id)).toBe(`${doc.title} mine`);
  });

  test("Reload the saved version asks first, then shows theirs", async ({ page, admin, newContext }) => {
    const doc = await savedElsewhere(page, admin, newContext);
    page.once("dialog", (d) => void d.dismiss());
    await dialog(page).getByRole("button", { name: "Reload the saved version" }).click();
    await expect(dialog(page)).toBeVisible();
    const asked: string[] = [];
    page.once("dialog", (d) => {
      asked.push(d.message());
      void d.accept();
    });
    await dialog(page).getByRole("button", { name: "Reload the saved version" }).click();
    await expect(dialog(page)).toHaveCount(0);
    expect(asked).toEqual(["Discard your changes?"]);
    await expect(page.getByLabel("Title")).toHaveValue(`${doc.title} theirs`);
    await expect(page.getByRole("button", { name: "Save", exact: true })).toBeDisabled();
    expect(await title(admin, doc.id)).toBe(`${doc.title} theirs`);
  });

  test("Escape keeps editing: nothing saved, the typing stays, focus returns", async ({ page, admin, newContext }) => {
    const doc = await savedElsewhere(page, admin, newContext);
    await page.keyboard.press("Escape");
    await expect(dialog(page)).toHaveCount(0);
    await expect(page.getByLabel("Title")).toHaveValue(`${doc.title} mine`);
    await expect(page.getByRole("button", { name: "Save", exact: true })).toBeFocused();
    expect(await title(admin, doc.id)).toBe(`${doc.title} theirs`);
  });

  test("a publish from another tab only moved the time: the save goes through silently", async ({ page, admin }) => {
    await withoutAutosave(page);
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(statusLine(page)).toHaveText("Status: Draft");
    expect((await admin.post(`/api/articles/${doc.id}/publish`)).status()).toBe(200);
    await page.getByLabel("Title").fill(`${doc.title} after`);
    await button(page, "Save draft").click();
    await expect(page.getByRole("status").filter({ hasText: "Saved." })).toBeVisible();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    expect((await stored(admin, doc.id)).title).toBe(`${doc.title} after`);
  });

  test("an autosave that finds the document changed opens the dialog", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(statusLine(page)).toHaveText("Status: Draft");
    expect((await admin.patch(`/api/articles/${doc.id}`, { data: { slug: "changed-elsewhere" } })).status()).toBe(200);
    await page.getByLabel("Title").fill(`${doc.title} auto`);
    await expect(page.getByRole("dialog", { name: "Changed since you opened it" })).toBeVisible({ timeout: INTERVAL + 5000 });
    await expect(page.getByRole("dialog").getByRole("listitem")).toHaveText(["Slug"]);
    // Keep editing: autosave waits for a save by hand rather than asking every interval.
    await page.keyboard.press("Escape");
    await expect(box(page).getByText("Autosave is paused until you save.")).toBeVisible();
    await page.getByLabel("Title").pressSequentially(" more");
    await page.waitForTimeout(INTERVAL + 1000);
    await expect(page.getByRole("dialog")).toHaveCount(0);
  });

  test("Save my changes keeps their other changes", async ({ page, admin }) => {
    await withoutAutosave(page);
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(statusLine(page)).toHaveText("Status: Draft");
    expect((await admin.patch(`/api/articles/${doc.id}`, { data: { slug: "theirs-elsewhere" } })).status()).toBe(200);
    await page.getByLabel("Title").fill(`${doc.title} mine`);
    await button(page, "Save draft").click();
    const dialog = page.getByRole("dialog", { name: "Changed since you opened it" });
    await expect(dialog).toContainText("Their changes to Slug stay.");
    await dialog.getByRole("button", { name: "Save my changes" }).click();
    await expect(dialog).toHaveCount(0);
    await expect.poll(async () => (await stored(admin, doc.id)).title).toBe(`${doc.title} mine`);
    expect(((await stored(admin, doc.id)) as unknown as { slug: string }).slug).toBe("theirs-elsewhere");
  });

  test("Keep editing also holds an autosave already waiting", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(statusLine(page)).toHaveText("Status: Draft");
    expect((await admin.patch(`/api/articles/${doc.id}`, { data: { slug: "elsewhere-too" } })).status()).toBe(200);
    // Typing starts the autosave wait; the save by hand gets there first and finds it stale.
    await page.getByLabel("Title").fill(`${doc.title} mine`);
    await button(page, "Save draft").click();
    const dialog = page.getByRole("dialog", { name: "Changed since you opened it" });
    await expect(dialog).toBeVisible();
    await page.waitForTimeout(INTERVAL + 500);
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await page.waitForTimeout(INTERVAL + 1000);
    await expect(dialog).toHaveCount(0);
    await expect(box(page).getByText("Autosave is paused until you save.")).toBeVisible();
  });
});

test.describe("autosave on create", { tag: "@cross" }, () => {
  test("a queued autosave doesn't make a second document after Save draft", async ({ page, admin }) => {
    await signIn(page, "editor");
    await page.goto("/admin/collections/articles/new/");
    const posts: string[] = [];
    page.on("response", async (r) => {
      if (r.request().method() === "POST" && new URL(r.url()).pathname === "/api/articles") posts.push(((await r.json()) as { id: string }).id);
    });
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    await page.route("**/api/articles", async (route) => {
      if (route.request().method() === "POST") await held;
      await route.fallback();
    });
    // The save after the POST fails, so the screen hands over and goes.
    await page.route("**/api/articles/*", (route) => (route.request().method() === "PATCH" ? route.abort() : route.fallback()));
    const name = uniqueTitle("Once");
    await page.getByLabel("Title").fill(name);
    await button(page, "Save draft").click();
    await page.getByLabel("Title").pressSequentially(" more");
    // The autosave wait passes while the POST is held, so one is queued behind it.
    await page.waitForTimeout(INTERVAL + 500);
    release();
    await expect(page).toHaveURL(/\/admin\/collections\/articles\/[0-9a-f-]{36}\/$/);
    await page.waitForTimeout(INTERVAL + 1000);
    expect(posts).toHaveLength(1);
    expect(page.url()).toContain(posts[0]);
    expect((await stored(admin, posts[0])).title).toBe(name);
  });

  for (const how of ["clicked", "pressed"]) test(`Publish ${how} while the first autosave makes the document still publishes it`, async ({ page, admin }) => {
    await signIn(page, "editor");
    await page.goto("/admin/collections/articles/new/");
    const posts: string[] = [];
    page.on("response", async (r) => {
      if (r.request().method() === "POST" && new URL(r.url()).pathname === "/api/articles") posts.push(((await r.json()) as { id: string }).id);
    });
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    await page.route("**/api/articles", async (route) => {
      if (route.request().method() === "POST") await held;
      await route.fallback();
    });
    const name = uniqueTitle("Pressed");
    await page.getByLabel("Title").fill(name);
    await expect(box(page).getByText("Saving…")).toBeVisible({ timeout: INTERVAL + 5000 });
    if (how === "clicked") {
      // Queued behind the autosave, it publishes the document the autosave made.
      await button(page, "Publish").click();
      release();
    } else {
      // A slow click: the box takes the stored document's lines between the press and the
      // release, and Publish must still be under the pointer.
      await button(page, "Publish").hover();
      await page.mouse.down();
      release();
      await expect(autosaved(page)).toBeVisible();
      await page.mouse.up();
    }
    await expect(statusLine(page)).toHaveText("Status: Published");
    expect(posts).toHaveLength(1);
    expect((await stored(admin, posts[0])).status).toBe("published");
  });

  test("a role that can create but not update isn't autosaved into a read-only form", async ({ page, admin }) => {
    const slug = `jots${Date.now().toString(36)}${crypto.randomUUID().slice(0, 4)}`;
    const made = await admin.post("/api/admin/collections", {
      data: {
        slug,
        labels: { singular: "Jot", plural: "Jots" },
        // Out of the menu and the dashboard, which other tests count.
        admin: { hidden: true },
        versions: { drafts: { autosave: { interval: 500 } } },
        access: { update: { role: "admin" } },
        fields: [{ name: "title", type: "text" }],
      },
    });
    expect(made.status(), await made.text()).toBe(201);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/new/`);
    const posts: string[] = [];
    page.on("request", (r) => {
      if (r.method() === "POST" && new URL(r.url()).pathname === `/api/${slug}`) posts.push(r.url());
    });
    await page.getByLabel("Title").fill("Typed by an editor");
    await page.waitForTimeout(2000);
    expect(posts).toEqual([]);
    await expect(page.getByLabel("Title")).toBeEditable();
    await expect(page).toHaveURL(new RegExp(`/collections/${slug}/new/$`));
    // Saving by hand still makes it.
    await page.getByRole("button", { name: "Save draft" }).click();
    await expect(page).toHaveURL(new RegExp(`/collections/${slug}/[0-9a-f-]{36}/$`));
    expect(posts).toHaveLength(1);
  });

  test("Move to Trash while an autosave comes due sends nothing after the DELETE", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(statusLine(page)).toHaveText("Status: Draft");
    const sent: string[] = [];
    page.on("request", (r) => {
      // Not the lock's release on the way out, which writes no document.
      if (r.url().includes(`/api/articles/${doc.id}`) && !r.url().endsWith("/lock") && ["PATCH", "DELETE"].includes(r.method())) sent.push(r.method());
    });
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    await page.route(`**/api/articles/${doc.id}`, async (route) => {
      if (route.request().method() === "DELETE") await held;
      await route.fallback();
    });
    await page.getByLabel("Title").fill(`${doc.title} going`);
    await page.getByRole("button", { name: "Move to Trash" }).click();
    await page.waitForTimeout(INTERVAL + 500);
    release();
    await expect(page).toHaveURL(/\/collections\/articles\/$/);
    await page.waitForTimeout(INTERVAL);
    expect(sent).toEqual(["DELETE"]);
  });

  test("an Author's new article is saved by hand first, then autosaves", async ({ page }) => {
    // An Author's update is "conditional" (their own only), which only the stored document answers.
    await signIn(page, "author");
    await page.goto("/admin/collections/articles/new/");
    const writes = articleWrites(page);
    const name = uniqueTitle("Authored");
    await page.getByLabel("Title").fill(name);
    await page.waitForTimeout(INTERVAL + 1000);
    expect(writes).toEqual([]);
    await button(page, "Save draft").click();
    await expect(page).toHaveURL(/\/admin\/collections\/articles\/[0-9a-f-]{36}\/$/);
    const id = /articles\/([^/]+)\//.exec(page.url())![1];
    await page.getByLabel("Title").fill(`${name} more`);
    await expect(autosaved(page)).toBeVisible({ timeout: INTERVAL + 5000 });
    expect(writes.filter((w) => w.startsWith("PATCH"))).toContain(`PATCH /api/articles/${id}?autosave=true`);
  });

  test("different leaves of a group: their leaf stays, and the dialog says so", async ({ page, admin }) => {
    const slug = `briefs${Date.now().toString(36)}${crypto.randomUUID().slice(0, 4)}`;
    const made = await admin.post("/api/admin/collections", {
      data: {
        slug,
        labels: { singular: "Brief", plural: "Briefs" },
        // Out of the menu and the dashboard, which other tests count.
        admin: { hidden: true },
        fields: [
          { name: "title", type: "text" },
          { name: "seo", label: "SEO", type: "group", fields: [{ name: "headline", type: "text" }, { name: "blurb", type: "text" }] },
        ],
      },
    });
    expect(made.status(), await made.text()).toBe(201);
    const res = await admin.post(`/api/${slug}`, { data: { title: "Brief", seo: { headline: "old", blurb: "old" } } });
    const { id } = (await res.json()) as { id: string };
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/${id}/`);
    await expect(page.getByLabel("Blurb")).toHaveValue("old");
    expect((await admin.patch(`/api/${slug}/${id}`, { data: { seo: { headline: "theirs" } } })).status()).toBe(200);
    await page.getByLabel("Blurb").fill("mine");
    await page.getByRole("button", { name: "Save", exact: true }).click();
    const dialog = page.getByRole("dialog", { name: "Changed since you opened it" });
    await expect(dialog).toContainText("Their changes to SEO › Headline stay.");
    await expect(dialog).not.toContainText("replaces");
    await dialog.getByRole("button", { name: "Save my changes" }).click();
    await expect(dialog).toHaveCount(0);
    await expect
      .poll(async () => ((await (await admin.get(`/api/${slug}/${id}`)).json()) as { seo: unknown }).seo)
      .toEqual({ headline: "theirs", blurb: "mine" });
  });
});


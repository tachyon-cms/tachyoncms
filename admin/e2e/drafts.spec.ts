import type { APIRequestContext, Page } from "@playwright/test";
import { expect, expectAccessible, signIn, test, uniqueTitle } from "./fixtures.ts";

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

    // And it survives a reload, read from the server.
    await page.reload();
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
    await expect(page.getByText("Related links to a draft that isn't published yet")).toBeVisible();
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
    await expect(statusLine(page)).toHaveText("Status: Draft");
    // Still unreadable: nothing is published blind.
    await button(page, "Publish").click();
    await expect(box(page).getByRole("alert")).toBeVisible();
    expect((await stored(admin, doc.id)).status).toBe("draft");
    // Readable again: Publish finds the pending publish and drops it.
    await page.unroute(path);
    await button(page, "Publish").click();
    await expect(statusLine(page)).toHaveText("Status: Published");
    await expect(box(page).getByText("Couldn't check the schedule; reload to see it.")).toHaveCount(0);
    await expect(button(page, "Cancel the schedule")).toHaveCount(0);
    expect(await (await admin.get(`/api/articles/${doc.id}/schedule`)).json()).toEqual({ publishAt: null, unpublishAt: null });
  });

  test("a pending publish that couldn't be dropped is said, with Cancel", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    expect((await admin.put(`/api/articles/${doc.id}/schedule`, { data: { publishAt: "2030-01-01T00:00:00Z" } })).status()).toBe(200);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await page.route(`**/api/articles/${doc.id}/schedule`, (route) => (route.request().method() === "PUT" ? route.abort() : route.fallback()));
    await button(page, "Publish now").click();
    await expect(
      box(page).getByText(/^Published, but the scheduled publish is still set for Jan 1, 2030(,| at) 1:00\sPM GMT\+13\. Cancel it, or it will replace this\.$/),
    ).toBeVisible();
    await expect(statusLine(page)).toHaveText("Status: Published");
    await expect(button(page, "Cancel the schedule")).toBeVisible();
    await expect(button(page, "Unpublish")).toBeVisible();
    await page.unrouteAll();
    await button(page, "Cancel the schedule").click();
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
    // The server cancels both jobs on a manual unpublish once that lands; stand in for it here.
    await page.route(`**/api/articles/${doc.id}/schedule`, (route) =>
      route.request().method() === "GET" ? route.fulfill({ json: { publishAt: null, unpublishAt: null } }) : route.fallback(),
    );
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

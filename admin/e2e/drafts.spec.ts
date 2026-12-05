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
    expect(asked).toEqual([`Unpublish “${doc.title} again”? It will no longer be on the site.`]);
    expect((await admin.get(`/api/articles/${doc.id}`)).status()).toBe(404);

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
    // WebKit's Intl joins the date and the time with "at".
    await expect(box(page).getByText(/^Scheduled for Dec 6, 2030(,| at) 9:00\sAM/)).toBeVisible();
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
    expect(await (await admin.get(`/api/articles/${doc.id}/schedule`)).json()).toEqual({ publishAt: null, unpublishAt: null });
  });

  test("Publish now publishes and drops the pending publish", async ({ page, admin }) => {
    const doc = await newArticle(admin);
    const res = await admin.put(`/api/articles/${doc.id}/schedule`, { data: { publishAt: "2030-01-01T00:00:00Z" } });
    expect(res.status(), await res.text()).toBe(200);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(statusLine(page)).toHaveText("Status: Scheduled");
    await button(page, "Publish now").click();
    await expect(statusLine(page)).toHaveText("Status: Published");
    expect(await (await admin.get(`/api/articles/${doc.id}/schedule`)).json()).toEqual({ publishAt: null, unpublishAt: null });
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
});

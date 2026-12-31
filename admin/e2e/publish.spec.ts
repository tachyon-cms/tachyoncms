import type { APIRequestContext, Page } from "@playwright/test";
import { apiAs, expect, expectAccessible, signIn, tab, test, uniqueTitle, USERS, withoutAutosave } from "./fixtures.ts";

const title = (page: Page) => page.getByLabel("Title");
const saved = (page: Page) => page.getByRole("status").filter({ hasText: "Saved." });

/** A page made through the API by `api`, and its edit screen's address. */
async function newPage(api: APIRequestContext, name = uniqueTitle("Page")) {
  const res = await api.post("/api/pages", { data: { title: name } });
  expect(res.status(), await res.text()).toBe(201);
  const { id } = (await res.json()) as { id: string };
  return { id, name, href: `/admin/collections/pages/${id}/` };
}

test.describe("publish box", { tag: "@cross" }, () => {
  test("create, save, trash and undo", async ({ page, admin }) => {
    const name = uniqueTitle("Created");
    await signIn(page, "editor");
    await page.goto("/admin/collections/pages/new/");
    await expect(page.getByRole("heading", { level: 1, name: "Add new page" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Move to Trash" })).toHaveCount(0);
    await expectAccessible(page);
    await title(page).fill(name);
    await page.getByRole("button", { name: "Create" }).click();

    await expect(page).toHaveURL(/\/admin\/collections\/pages\/[0-9a-f-]{36}\/$/);
    const id = /pages\/([^/]+)\//.exec(page.url())![1];
    await expect(page.getByRole("heading", { level: 1, name })).toBeVisible();
    // The new screen says it saved, and focus starts on its heading rather than nowhere.
    await expect(saved(page)).toBeVisible();
    await expect(page.getByRole("heading", { level: 1, name })).toBeFocused();
    await expect(page.getByText("Last saved just now")).toBeVisible();
    await expect(page.getByRole("button", { name: "Save" })).toBeDisabled();
    await expectAccessible(page);

    await title(page).fill(`${name} again`);
    await page.getByRole("button", { name: "Save" }).click();
    await expect(saved(page)).toBeVisible();
    expect(((await (await admin.get(`/api/pages/${id}`)).json()) as { title: string }).title).toBe(`${name} again`);

    await page.getByRole("button", { name: "Move to Trash" }).click();
    await expect(page).toHaveURL(/\/admin\/collections\/pages\/$/);
    await expect(page.getByRole("main").getByText(`Moved “${name} again” to the Trash.`)).toBeVisible();
    expect((await admin.get(`/api/pages/${id}`)).status()).toBe(404);
    await page.getByRole("button", { name: "Undo" }).click();
    await expect(page.getByRole("main").getByText(`“${name} again” is back from the Trash.`)).toBeVisible();
    await expect(page.getByRole("link", { name: `${name} again`, exact: true })).toBeVisible();
  });

  test("Ctrl+S saves", async ({ page, admin }) => {
    const doc = await newPage(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await title(page).fill(`${doc.name} keyed`);
    await page.keyboard.press("ControlOrMeta+s");
    await expect(saved(page)).toBeVisible();
    expect(((await (await admin.get(`/api/pages/${doc.id}`)).json()) as { title: string }).title).toBe(`${doc.name} keyed`);
  });

  test("leaving with changes asks first", async ({ page, admin }) => {
    const doc = await newPage(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    // Nothing changed: no question.
    await page.getByRole("link", { name: "Pages", exact: true }).first().click();
    await expect(page).toHaveURL(/\/collections\/pages\/$/);
    await page.goto(doc.href);

    await title(page).fill("unsaved");
    const asked: string[] = [];
    page.once("dialog", (d) => {
      asked.push(d.message());
      void d.dismiss();
    });
    await page.locator("main .crumb a").click();
    await expect.poll(() => asked).toEqual(["Leave without saving? Your changes will be lost."]);
    await expect(page).toHaveURL(new RegExp(`${doc.id}/$`));
    await expect(title(page)).toHaveValue("unsaved");

    page.once("dialog", (d) => void d.accept());
    await page.locator("main .crumb a").click();
    await expect(page).toHaveURL(/\/collections\/pages\/$/);
    expect(((await (await admin.get(`/api/pages/${doc.id}`)).json()) as { title: string }).title).toBe(doc.name);

    // Closing the tab: the browser's own question.
    await page.goto(doc.href);
    await title(page).fill("unsaved again");
    const unload = new Promise<string>((resolve) =>
      page.once("dialog", (d) => {
        resolve(d.type());
        void d.accept();
      }),
    );
    await page.close({ runBeforeUnload: true });
    expect(await unload).toBe("beforeunload");
  });

  test("Author can't edit another's post and sees why", async ({ page, admin }) => {
    const theirs = await newPage(admin);
    const author = await apiAs(USERS.author.email);
    const mine = await newPage(author);
    await author.dispose();
    await signIn(page, "author");

    await page.goto(theirs.href);
    await expect(page.getByText("You can view this page but not change it.")).toBeVisible();
    await expect(title(page)).toHaveValue(theirs.name);
    await expect(title(page)).toHaveAttribute("aria-readonly", "true");
    await expect(page.getByRole("button", { name: "Save" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Move to Trash" })).toHaveCount(0);
    await expectAccessible(page);

    await page.goto(mine.href);
    await expect(title(page)).not.toHaveAttribute("aria-readonly", "true");
    await expect(page.getByRole("button", { name: "Save" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Move to Trash" })).toBeVisible();
  });

  test("Author opens someone else's published post as its published copy, read-only", async ({ page, admin }) => {
    // Live on the site, with a newer draft the Author mustn't see.
    const live = uniqueTitle("Live");
    const made = await admin.post("/api/articles", { data: { title: live } });
    expect(made.status(), await made.text()).toBe(201);
    const { id } = (await made.json()) as { id: string };
    expect((await admin.post(`/api/articles/${id}/publish`)).status()).toBe(200);
    expect((await admin.patch(`/api/articles/${id}`, { data: { title: `${live} unpublished` } })).status()).toBe(200);
    const author = await apiAs(USERS.author.email);
    const res = await author.post("/api/articles", { data: { title: `${live} mine` } });
    expect(res.status(), await res.text()).toBe(201);
    await author.dispose();
    await signIn(page, "author");

    // The list's own requests only: the dashboard that sign-in lands on asks for its
    // Recently edited answers too, and the move to the list can catch that in flight.
    const asked: string[] = [];
    page.on("request", (r) => {
      if (/\/api\/articles\/[^?]*access/.test(r.url()) && r.frame().url().includes("/admin/collections/articles/")) asked.push(r.url());
    });
    await page.goto(`/admin/collections/articles/?search=${encodeURIComponent(live)}`);
    const theirs = page.getByRole("row").filter({ has: page.getByRole("link", { name: live, exact: true }) });
    await expect(theirs.getByRole("link", { name: `View ${live}`, exact: true })).toBeVisible();
    await expect(theirs.getByRole("link", { name: /^Edit / })).toHaveCount(0);
    await expect(theirs.getByRole("button", { name: /^Trash/ })).toHaveCount(0);
    await expect(theirs.getByRole("checkbox")).toHaveCount(0);
    const mine = page.getByRole("row").filter({ has: page.getByRole("link", { name: `${live} mine`, exact: true }) });
    await expect(mine.getByRole("link", { name: `Edit ${live} mine`, exact: true })).toBeVisible();
    await expect(mine.getByRole("checkbox")).toBeVisible();
    // The page's answers in one request.
    expect(asked).toHaveLength(1);
    expect(asked[0]).toContain("/api/articles/access?ids=");
    await expectAccessible(page);

    await theirs.getByRole("link", { name: `View ${live}`, exact: true }).click();
    await expect(page).toHaveURL(new RegExp(`/articles/${id}/$`));
    await expect(page.getByRole("heading", { level: 1, name: live })).toBeVisible();
    await expect(page.getByRole("main").getByText("You're reading the published copy, as it stands on the site. The draft behind it is hidden from you.")).toBeVisible();
    await expect(page.getByText("You can view this article but not change it.")).toBeVisible();
    await expect(page.getByRole("link", { name: "API URL" })).toHaveAttribute("href", `/api/articles/${id}`);
    await expect(page.locator("main .crumb")).toContainText("View article");
    await expect(title(page)).toHaveValue(live);
    await expect(title(page)).toHaveAttribute("aria-readonly", "true");
    await expect(page.getByRole("button", { name: "Save draft" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Move to Trash" })).toHaveCount(0);
    await expectAccessible(page);

    // Landing on the address straight off does the same.
    await page.reload();
    await expect(title(page)).toHaveValue(live);
    await expect(page.getByText("Not found")).toHaveCount(0);
  });

  test("a failed save keeps the form", async ({ page, admin }) => {
    const doc = await newPage(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await page.route(`**/api/pages/${doc.id}`, (route) => (route.request().method() === "PATCH" ? route.abort() : route.continue()));
    await title(page).fill(`${doc.name} kept`);
    const save = page.getByRole("button", { name: "Save" });
    await save.click();
    await expect(
      page.getByText("Couldn't save: the server didn't answer. Nothing was saved; your changes are still here."),
    ).toBeVisible();
    await expect(title(page)).toHaveValue(`${doc.name} kept`);
    // Still dirty: Save is there to press again.
    await expect(save).toBeEnabled();

    await page.unroute(`**/api/pages/${doc.id}`);
    await save.click();
    await expect(saved(page)).toBeVisible();
    await expect(save).toBeDisabled();
    expect(((await (await admin.get(`/api/pages/${doc.id}`)).json()) as { title: string }).title).toBe(`${doc.name} kept`);
  });

  test("typing while Create is on its way saves that too, in one document", async ({ page, admin }) => {
    const name = uniqueTitle("Racing");
    const asked: string[] = [];
    page.on("dialog", (d) => {
      asked.push(d.message());
      void d.dismiss();
    });
    await signIn(page, "editor");
    await page.goto("/admin/collections/pages/new/");
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    await page.route("**/api/pages", async (route) => {
      if (route.request().method() === "POST") await held;
      await route.continue();
    });
    await title(page).fill(name);
    const posted = page.waitForRequest((r) => r.method() === "POST" && new URL(r.url()).pathname === "/api/pages");
    await page.getByRole("button", { name: "Create" }).click();
    await posted;
    await title(page).fill(`${name} more`);
    release();

    await expect(page).toHaveURL(/\/admin\/collections\/pages\/[0-9a-f-]{36}\/$/);
    await expect(title(page)).toHaveValue(`${name} more`);
    const found = (await (await admin.get("/api/pages", { params: { "where[title][like]": name } })).json()) as {
      docs: { title: string }[];
    };
    expect(found.docs.map((d) => d.title)).toEqual([`${name} more`]);
    expect(asked).toEqual([]);
  });

  test("Ctrl+S with focus still in a Json box saves what it holds", async ({ page, admin }) => {
    const res = await admin.post("/api/kinds", { data: { text: uniqueTitle("Json") } });
    expect(res.status(), await res.text()).toBe(201);
    const { id } = (await res.json()) as { id: string };
    await signIn(page, "editor");
    await page.goto(`/admin/collections/kinds/${id}/`);
    const json = page.getByLabel("Json");
    await json.fill('{"kept": true}');
    await expect(json).toBeFocused();
    await page.keyboard.press("ControlOrMeta+s");
    await expect(saved(page)).toBeVisible();
    expect(((await (await admin.get(`/api/kinds/${id}`)).json()) as { json: unknown }).json).toEqual({ kept: true });
  });

  test("Ctrl+S on an unchanged form sends nothing", async ({ page, admin }) => {
    const doc = await newPage(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(title(page)).toHaveValue(doc.name);
    const writes: string[] = [];
    page.on("request", (r) => {
      if (r.method() !== "GET") writes.push(`${r.method()} ${r.url()}`);
    });
    await title(page).focus();
    await page.keyboard.press("ControlOrMeta+s");
    // Long enough for a save to have left.
    await page.waitForTimeout(500);
    expect(writes).toEqual([]);
  });

  test("a document whose access can't be read shows the error, not a form", async ({ page, admin }) => {
    const doc = await newPage(admin);
    await page.route(`**/api/pages/${doc.id}/access`, (route) =>
      route.fulfill({ status: 500, contentType: "application/problem+json", body: JSON.stringify({ title: "Boom", requestId: "req-access" }) }),
    );
    await signIn(page, "editor");
    await page.goto(doc.href);
    // The load error's own alert: a type another test deletes meanwhile can add the content-model banner.
    const failed = page.getByRole("alert").filter({ hasText: "Boom" });
    await expect(failed).toBeVisible();
    await expect(failed).toContainText("Request ID: req-access");
    await expect(title(page)).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Save" })).toHaveCount(0);
  });

  test("Back to the list after an Undo doesn't bring the trash notice back", async ({ page, admin }) => {
    const doc = await newPage(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await page.getByRole("button", { name: "Move to Trash" }).click();
    await expect(page.getByRole("main").getByText(`Moved “${doc.name}” to the Trash.`)).toBeVisible();
    await page.getByRole("button", { name: "Undo" }).click();
    await expect(page.getByRole("main").getByText(`“${doc.name}” is back from the Trash.`)).toBeVisible();
    await page.getByRole("link", { name: doc.name, exact: true }).click();
    await expect(title(page)).toHaveValue(doc.name);
    await page.goBack();
    await expect(page).toHaveURL(/\/admin\/collections\/pages\/$/);
    await expect(page.getByRole("link", { name: doc.name, exact: true })).toBeVisible();
    await expect(page.getByRole("main").getByText("to the Trash.")).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Undo" })).toHaveCount(0);
  });

  test("under 960 px only the publish box goes above the fields", async ({ page }) => {
    await page.setViewportSize({ width: 600, height: 900 });
    await signIn(page, "admin");
    await page.goto("/admin/collections/layouts/new/");
    const publish = page.getByRole("group", { name: "Publish" });
    const [box, first, side] = [
      await publish.boundingBox(),
      await page.getByLabel(/^Title/).boundingBox(),
      await page.locator(".doc-side").getByLabel("Side").boundingBox(),
    ];
    expect(box!.y + box!.height).toBeLessThanOrEqual(first!.y);
    expect(side!.y).toBeGreaterThan(first!.y);
  });

  test("a refused patch after Create opens the new document with the typing kept", async ({ page, admin }) => {
    const name = uniqueTitle("Refused");
    await signIn(page, "editor");
    await page.goto("/admin/collections/pages/new/");
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    await page.route("**/api/pages", async (route) => {
      if (route.request().method() === "POST") await held;
      await route.continue();
    });
    await page.route("**/api/pages/*", (route) =>
      route.request().method() === "PATCH"
        ? route.fulfill({
            status: 422,
            contentType: "application/problem+json",
            body: JSON.stringify({ title: "Unprocessable", errors: [{ path: "title", message: "is too dull" }] }),
          })
        : route.continue(),
    );
    await title(page).fill(name);
    const posted = page.waitForRequest((r) => r.method() === "POST" && new URL(r.url()).pathname === "/api/pages");
    await page.getByRole("button", { name: "Create" }).click();
    await posted;
    await title(page).fill(`${name} dull`);
    release();

    await expect(page).toHaveURL(/\/admin\/collections\/pages\/[0-9a-f-]{36}\/$/);
    await expect(title(page)).toHaveValue(`${name} dull`);
    const summary = page.locator(".summary");
    await expect(summary).toBeFocused();
    await summary.getByRole("link", { name: "Title: is too dull" }).click();
    await expect(title(page)).toBeFocused();
    await expect(page.getByRole("button", { name: "Save" })).toBeEnabled();
    const found = (await (await admin.get("/api/pages", { params: { "where[title][like]": name } })).json()) as {
      docs: { title: string }[];
    };
    expect(found.docs.map((d) => d.title)).toEqual([name]);

    // Saving again goes through, on the updatedAt the create answered with.
    await page.unroute("**/api/pages/*");
    const statuses: number[] = [];
    page.on("response", (r) => {
      if (r.request().method() === "PATCH") statuses.push(r.status());
    });
    await page.getByRole("button", { name: "Save" }).click();
    await expect(saved(page)).toBeVisible();
    expect(statuses).toEqual([200]);
    const again = (await (await admin.get("/api/pages", { params: { "where[title][like]": name } })).json()) as {
      docs: { title: string }[];
    };
    expect(again.docs.map((d) => d.title)).toEqual([`${name} dull`]);
  });

  test("a patch after Create that landed but lost its answer leaves the form on what's stored", async ({ page, admin }) => {
    const name = uniqueTitle("Landed");
    await signIn(page, "editor");
    await page.goto("/admin/collections/pages/new/");
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    await page.route("**/api/pages", async (route) => {
      if (route.request().method() === "POST") await held;
      await route.continue();
    });
    // The server stores it; the browser never hears back.
    await page.route("**/api/pages/*", async (route) => {
      if (route.request().method() !== "PATCH") return route.continue();
      await route.fetch();
      await route.abort();
    });
    await title(page).fill(name);
    const posted = page.waitForRequest((r) => r.method() === "POST" && new URL(r.url()).pathname === "/api/pages");
    await page.getByRole("button", { name: "Create" }).click();
    await posted;
    await title(page).fill(`${name} landed`);
    release();

    await expect(page).toHaveURL(/\/admin\/collections\/pages\/[0-9a-f-]{36}\/$/);
    await expect(page.getByText("Couldn't save: the server didn't answer.", { exact: false })).toBeVisible();
    await expect(title(page)).toHaveValue(`${name} landed`);
    await page.unroute("**/api/pages/*");
    const statuses: number[] = [];
    page.on("response", (r) => {
      if (r.request().method() === "PATCH") statuses.push(r.status());
    });
    await title(page).fill(`${name} next`);
    await page.getByRole("button", { name: "Save" }).click();
    await expect(saved(page)).toBeVisible();
    expect(statuses).toEqual([200]);
    const found = (await (await admin.get("/api/pages", { params: { "where[title][like]": name } })).json()) as {
      docs: { title: string }[];
    };
    expect(found.docs.map((d) => d.title)).toEqual([`${name} next`]);
  });

  test("Back to a document after Create doesn't say Saved again", async ({ page }) => {
    await signIn(page, "editor");
    await page.goto("/admin/collections/pages/new/");
    const name = uniqueTitle("Again");
    await title(page).fill(name);
    await page.getByRole("button", { name: "Create" }).click();
    await expect(saved(page)).toBeVisible();
    await page.locator("main .crumb a").click();
    await expect(page).toHaveURL(/\/collections\/pages\/$/);
    await page.goBack();
    await expect(title(page)).toHaveValue(name);
    await expect(page.getByRole("heading", { level: 1, name })).not.toBeFocused();
    await expect(saved(page)).toHaveCount(0);
  });

  test("leaving before the new document loads doesn't replay the handover on Back", async ({ page }) => {
    await signIn(page, "editor");
    await page.goto("/admin/collections/pages/new/");
    const name = uniqueTitle("Early");
    let release = () => {};
    const held = new Promise<void>((r) => (release = r));
    let first = true;
    await page.route(
      (url) => /^\/api\/pages\/[0-9a-f-]{36}$/.test(url.pathname),
      async (route) => {
        if (route.request().method() === "GET" && first) {
          first = false;
          await held;
        }
        await route.continue().catch(() => {});
      },
    );
    await title(page).fill(name);
    await page.getByRole("button", { name: "Create" }).click();
    await expect(page).toHaveURL(/\/admin\/collections\/pages\/[0-9a-f-]{36}\/$/);
    await page.locator("main .crumb a").click();
    await expect(page).toHaveURL(/\/collections\/pages\/$/);
    await page.goBack();
    await expect(title(page)).toHaveValue(name);
    await expect(page.getByRole("heading", { level: 1, name })).not.toBeFocused();
    await expect(saved(page)).toHaveCount(0);
    release();
  });

  test("text a Json box can't read still asks before leaving", async ({ page, admin }) => {
    const res = await admin.post("/api/kinds", { data: { text: uniqueTitle("BadJson") } });
    expect(res.status(), await res.text()).toBe(201);
    const { id } = (await res.json()) as { id: string };
    await signIn(page, "editor");
    await page.goto(`/admin/collections/kinds/${id}/`);
    await page.getByLabel("Json").fill("{");
    const asked: string[] = [];
    page.once("dialog", (d) => {
      asked.push(d.message());
      void d.dismiss();
    });
    await page.locator("main .crumb a").click();
    await expect.poll(() => asked).toEqual(["Leave without saving? Your changes will be lost."]);
    await expect(page).toHaveURL(new RegExp(`${id}/$`));
  });

  test("Tab reaches Save after the sidebar fields, at any width", async ({ page }) => {
    await signIn(page, "admin");
    for (const width of [1280, 600]) {
      await page.setViewportSize({ width, height: 900 });
      await page.goto("/admin/collections/layouts/new/");
      await page.locator(".doc-side").getByLabel("Side").focus();
      await tab(page);
      await expect(page.getByRole("button", { name: "Create" })).toBeFocused();
      // Above the sidebar on screen.
      const [box, side] = [await page.getByRole("group", { name: "Publish" }).boundingBox(), await page.locator(".doc-side").getByLabel("Side").boundingBox()];
      expect(box!.y).toBeLessThan(side!.y);
    }
  });
});

test.describe("permalink, footer and globals", { tag: "@cross" }, () => {
  test("permalink follows the slug", async ({ page }) => {
    await withoutAutosave(page);
    await signIn(page, "editor");
    await page.goto("/admin/collections/articles/new/");
    // The server makes the slug from the title on the first save.
    await expect(page.getByText("Permalink: (set when you first save)")).toBeVisible();
    const name = uniqueTitle("Linked");
    await title(page).fill(name);
    await page.getByRole("button", { name: "Save draft" }).click();
    await expect(page).toHaveURL(/\/admin\/collections\/articles\/[0-9a-f-]{36}\/$/);
    const slug = page.getByLabel(/^Slug/);
    const stored = await slug.inputValue();
    expect(stored).not.toBe("");
    await expect(page.getByText(`Permalink: /articles/${stored}`)).toBeVisible();
    await slug.fill("about/team");
    await expect(page.getByText("Permalink: /articles/about%2Fteam")).toBeVisible();
    await slug.fill("");
    await expect(page.getByText("Permalink: (no permalink until Slug is filled in)")).toBeVisible();
    await slug.fill("about/team");
    // A path, not a link: the site's address isn't the admin's.
    await expect(page.getByRole("link", { name: /\/articles\// })).toHaveCount(0);
    await title(page).focus();
    await page.getByRole("button", { name: "Edit permalink" }).click();
    await expect(slug).toBeFocused();
    await expectAccessible(page);
  });

  test("the footer shows the ID and the API URL, unless the collection hides it", async ({ page, admin }) => {
    const doc = await newPage(admin);
    await signIn(page, "editor");
    await page.goto(doc.href);
    await expect(page.getByText(doc.id, { exact: true })).toBeVisible();
    await expect(page.getByRole("button", { name: "Copy ID" })).toBeVisible();
    const api = page.getByRole("link", { name: "API URL" });
    await expect(api).toHaveAttribute("href", `/api/pages/${doc.id}?draft=true`);
    await expect(api).toHaveAttribute("target", "_blank");
    await expect(api).toHaveAttribute("rel", "noopener noreferrer");
    await expectAccessible(page);

    const res = await admin.post("/api/events", { data: { title: uniqueTitle("Event") } });
    const { id } = (await res.json()) as { id: string };
    await page.goto(`/admin/collections/events/${id}/`);
    await expect(page.getByText(id, { exact: true })).toBeVisible();
    await expect(page.getByRole("link", { name: "API URL" })).toHaveCount(0);
  });

  test("global saves and reloads; its first save makes it", async ({ page, admin }) => {
    // A global of its own, so this run's first save is the first there is.
    const slug = `site${Date.now().toString(36)}${crypto.randomUUID().slice(0, 4)}`;
    const made = await admin.post("/api/admin/collections", {
      data: { slug, kind: "global", labels: { singular: "Site", plural: "Site" }, fields: [{ name: "siteName", type: "text" }] },
    });
    expect(made.status(), await made.text()).toBe(201);
    const before = (await (await admin.get(`/api/globals/${slug}`)).json()) as { updatedAt?: string };
    expect(before.updatedAt).toBeUndefined();

    const name = uniqueTitle("Site");
    await signIn(page, "admin");
    await page.goto(`/admin/globals/${slug}/`);
    await expect(page.getByRole("heading", { level: 1, name: "Site" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Move to Trash" })).toHaveCount(0);
    await expect(page.getByRole("link", { name: "API URL" })).toHaveAttribute("href", `/api/globals/${slug}?draft=true`);
    await expectAccessible(page);
    await page.getByLabel("Site name").fill(name);
    await page.getByRole("button", { name: "Save" }).click();
    await expect(saved(page)).toBeVisible();
    await page.reload();
    await expect(page.getByLabel("Site name")).toHaveValue(name);
    const after = (await (await admin.get(`/api/globals/${slug}`)).json()) as { siteName: string; updatedAt?: string };
    expect(after.siteName).toBe(name);
    expect(after.updatedAt).toEqual(expect.any(String));
  });

  test("a Viewer sees a global read-only", async ({ page }) => {
    await signIn(page, "viewer");
    await page.goto("/admin/globals/settings/");
    await expect(page.getByText("You can view Settings but not change it.")).toBeVisible();
    await expect(page.getByLabel("Site name")).toHaveAttribute("aria-readonly", "true");
  });

  test("an upload's filename fills its permalink", async ({ page, admin }) => {
    const png = Buffer.from(
      "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
      "base64",
    );
    const res = await admin.post("/api/library", {
      multipart: { file: { name: `${uniqueTitle("pic").replace(/\W+/g, "-")}.png`, mimeType: "image/png", buffer: png } },
    });
    expect(res.status(), await res.text()).toBe(201);
    const doc = (await res.json()) as { id: string; filename: string };
    await signIn(page, "editor");
    await page.goto(`/admin/collections/library/${doc.id}/`);
    await expect(page.getByText(`Permalink: /media/${encodeURIComponent(doc.filename)}`)).toBeVisible();
    // Nothing to change it with: the filename is the server's.
    await expect(page.getByRole("button", { name: "Edit permalink" })).toHaveCount(0);
  });
});

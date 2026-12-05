import type { APIRequestContext, Page } from "@playwright/test";
import { apiAs, expect, expectAccessible, signIn, test, uniqueTitle, USERS } from "./fixtures.ts";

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
    await expect(page.getByText(/^Last saved (now|\d+s ago)$/)).toBeVisible();
    await expect(page.getByRole("button", { name: "Save" })).toBeDisabled();
    await expectAccessible(page);

    await title(page).fill(`${name} again`);
    await page.getByRole("button", { name: "Save" }).click();
    await expect(saved(page)).toBeVisible();
    expect(((await (await admin.get(`/api/pages/${id}`)).json()) as { title: string }).title).toBe(`${name} again`);

    await page.getByRole("button", { name: "Move to Trash" }).click();
    await expect(page).toHaveURL(/\/admin\/collections\/pages\/$/);
    await expect(page.getByText(`Moved “${name} again” to the Trash.`)).toBeVisible();
    expect((await admin.get(`/api/pages/${id}`)).status()).toBe(404);
    await page.getByRole("button", { name: "Undo" }).click();
    await expect(page.getByText(`“${name} again” is back from the Trash.`)).toBeVisible();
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
});

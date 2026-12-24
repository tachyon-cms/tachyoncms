import type { APIRequestContext, Page } from "@playwright/test";
import { PASSWORD, expect, expectAccessible, newUser, signIn, test, uniqueTitle } from "./fixtures.ts";

// The Users screens (spec step 3). Each test makes the people it changes, and finds them by a
// search for its own tag, since every other spec adds users too.

const table = (page: Page) => page.getByRole("main").getByRole("table");
const bar = (page: Page) => page.getByRole("region", { name: "Bulk actions" });
const rowOf = (page: Page, name: string) => table(page).getByRole("row").filter({ has: page.getByRole("link", { name, exact: true }) });

/** Two new users named after `tag`, and the Users list open on just them. */
async function two(page: Page, admin: APIRequestContext, tag: string) {
  const people = [await newUser(admin, "viewer", `${tag} One`), await newUser(admin, "viewer", `${tag} Two`)];
  await signIn(page, "admin");
  await page.goto(`/admin/collections/users/?search=${encodeURIComponent(tag)}`);
  for (const p of people) await expect(rowOf(page, p.name)).toBeVisible();
  return people;
}

test.describe("deleting users (D8)", () => {
  test("bulk delete of two users, one refused, named in the summary", async ({ page, admin }) => {
    const [linked, free] = await two(page, admin, uniqueTitle("Gone"));
    // A review naming one of them: the server refuses that delete while it links there.
    const review = await admin.post("/api/reviews", { data: { title: uniqueTitle("Review"), author: linked.id } });
    expect(review.status(), await review.text()).toBe(201);

    for (const p of [linked, free]) await table(page).getByRole("checkbox", { name: `Select ${p.name}`, exact: true }).check();
    await expect(bar(page).getByRole("button", { name: "Move to Trash" })).toHaveCount(0);
    await bar(page).getByRole("button", { name: "Delete permanently" }).click();
    const dialog = page.getByRole("dialog", { name: "Delete 2 users?" });
    await expect(dialog).toContainText("can't be restored");
    await dialog.getByRole("button", { name: "Delete permanently" }).click();
    await expect(dialog).toBeHidden();

    const said = bar(page).getByRole("status");
    await expect(said).toHaveText(`Deleted 1 user. 1 couldn't be deleted: ${linked.name} (1 other document links to this one; remove that link first).`);
    await expect(said).toBeFocused();
    await expect(bar(page).getByRole("button", { name: "Undo" })).toHaveCount(0);
    await expect(rowOf(page, free.name)).toHaveCount(0);
    await expect(rowOf(page, linked.name)).toBeVisible();
  });

  test("the delete dialogs pass axe", async ({ page, admin }) => {
    const [one, other] = await two(page, admin, uniqueTitle("Axe"));
    const row = rowOf(page, one.name);
    await row.hover();
    const opener = row.getByRole("button", { name: `Delete ${one.name}`, exact: true });
    await opener.click();
    const single = page.getByRole("dialog", { name: `Delete ${one.name}?` });
    await expect(single).toContainText("This can't be undone");
    await expect(single).toContainText(`${one.email} is free again`);
    await expectAccessible(page);
    await single.getByRole("button", { name: "Cancel" }).click();
    await expect(single).toBeHidden();
    await expect(opener).toBeFocused();

    for (const p of [one, other]) await table(page).getByRole("checkbox", { name: `Select ${p.name}`, exact: true }).check();
    const bulkButton = bar(page).getByRole("button", { name: "Delete permanently" });
    await bulkButton.click();
    const bulk = page.getByRole("dialog", { name: "Delete 2 users?" });
    await expect(bulk).toBeVisible();
    await expectAccessible(page);
    await bulk.getByRole("button", { name: "Cancel" }).click();
    await expect(bulk).toBeHidden();
    await expect(bulkButton).toBeFocused();

    // The single delete for real: the row goes, it's said once, and there's no Undo.
    await row.hover();
    await opener.click();
    await single.getByRole("button", { name: `Delete ${one.name}`, exact: true }).click();
    await expect(single).toBeHidden();
    await expect(row).toHaveCount(0);
    await expect(page.getByRole("main").getByRole("status").filter({ hasText: `Deleted ${one.name}.` })).toHaveCount(1);
    await expect(page.getByRole("main").getByRole("button", { name: "Undo" })).toHaveCount(0);
    await expect(page.getByRole("heading", { level: 1 })).toBeFocused();
    await expectAccessible(page);
  });

  test("the users list passes axe as a manager who isn't an Admin", async ({ page, admin }) => {
    // A role of its own that manages people, and someone holding it; the seed has none.
    const role = `people_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 4)}`;
    const made = await admin.post("/api/admin/roles", { data: { slug: role, name: `People manager ${role}`, abilities: { content: "own", schemas: false, users: true } } });
    expect(made.status(), await made.text()).toBe(201);
    const tag = uniqueTitle("Managed");
    const email = `${tag.toLowerCase().replace(/[^a-z0-9]+/g, "-")}-pm@e2e.test`;
    const pm = await admin.post("/api/users", { data: { name: `${tag} Pat`, email, password: PASSWORD, role } });
    expect(pm.status(), await pm.text()).toBe(201);
    const author = await newUser(admin, "author", `${tag} Ann`);
    const boss = await newUser(admin, "admin", `${tag} Ada`);

    await signIn(page, { email });
    await page.goto(`/admin/collections/users/?search=${encodeURIComponent(tag)}`);
    // An Admin is out of a manager's reach: View, no Delete and no checkbox; an Author is in it.
    const ada = rowOf(page, boss.name);
    await expect(ada.getByRole("link", { name: `View ${boss.name}`, exact: true })).toBeAttached();
    await expect(ada.getByRole("checkbox")).toHaveCount(0);
    await expect(rowOf(page, author.name).getByRole("checkbox", { name: `Select ${author.name}`, exact: true })).toBeVisible();
    await expectAccessible(page);
  });
});

test.describe("adding users (D6)", () => {
  test("an Admin adds someone with a temporary password, who signs in with it", async ({ page, newContext }) => {
    const name = uniqueTitle("Invited");
    const email = `${name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}@e2e.test`;
    await signIn(page, "admin");
    await page.goto("/admin/collections/users/");
    const main = page.getByRole("main");
    await main.getByRole("link", { name: "Add new user", exact: true }).click();
    await expect(main.getByRole("heading", { level: 1, name: "Add new user" })).toBeVisible();

    await main.getByRole("textbox", { name: "Name" }).fill(name);
    const box = main.getByRole("group", { name: "Account" });
    await box.getByRole("textbox", { name: /^Email/ }).fill(email);
    await expect(box.getByRole("combobox", { name: "Role" })).toHaveValue("viewer");
    const field = box.getByRole("textbox", { name: "Temporary password" });
    // T1: plain text, which the browser won't offer to save as the Admin's own login.
    await expect(field).toHaveAttribute("type", "text");
    await expect(field).toHaveAttribute("autocomplete", "off");
    // Read once and never printed: a failing match says only true or false.
    const password = await field.inputValue();
    expect(/^[2-9a-km-z]{4}(-[2-9a-km-z]{4}){3}$/.test(password)).toBe(true);
    await expectAccessible(page);

    const created = page.waitForResponse((r) => r.request().method() === "POST" && new URL(r.url()).pathname === "/api/users");
    await box.getByRole("button", { name: "Create user" }).click();
    expect((await created).status()).toBe(201);
    await expect(page).toHaveURL(/\/admin\/collections\/users\/[^/]+\/$/);
    await expect(main.locator(".banner.info")).toHaveText(`${name} can sign in now with ${email}.`);
    // Gone from the screen and never put in the history entry (C13).
    expect(await main.locator("input").evaluateAll((inputs, p) => inputs.some((i) => (i as HTMLInputElement).value === p), password)).toBe(false);
    expect(await page.evaluate((p) => JSON.stringify(history.state ?? {}).includes(p), password)).toBe(false);

    // The new person signs in with what the Admin sent them.
    const theirs = await (await newContext()).newPage();
    await theirs.goto("/admin/sign-in/");
    const form = theirs.getByRole("main");
    await form.getByLabel("Email").fill(email);
    await form.getByLabel("Password", { exact: true }).fill(password);
    await form.getByRole("button", { name: "Sign in" }).click();
    await expect(theirs).toHaveURL(/\/admin\/$/);
  });
});

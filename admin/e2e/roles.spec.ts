import type { APIRequestContext, Page } from "@playwright/test";
import { expect, expectAccessible, newUser, signIn, test, uniqueTitle } from "./fixtures.ts";

// The Roles screen (spec D10-D12). Each test makes the roles it changes, named for itself, since
// other specs add roles too.

const main = (page: Page) => page.getByRole("main");
const custom = (page: Page) => main(page).getByRole("table", { name: "Custom" });
const rowOf = (page: Page, name: string) => custom(page).getByRole("row").filter({ has: page.getByRole("rowheader", { name, exact: true }) });

/** A custom role made through the API, and its slug. */
async function newRole(admin: APIRequestContext, name: string, abilities = { content: "read", schemas: false, users: false }) {
  const slug = name.toLowerCase().replace(/[^a-z0-9]+/g, "_");
  const res = await admin.post("/api/admin/roles", { data: { slug, name, abilities } });
  expect(res.status(), await res.text()).toBe(201);
  return slug;
}

test("add, edit and delete a custom role; the screen and its dialogs pass axe", async ({ page }) => {
  const name = uniqueTitle("Proofreader");
  await signIn(page, "admin");
  await page.goto("/admin/settings/roles/");
  await expect(main(page).getByRole("table", { name: "Built in" })).toBeVisible();
  await expectAccessible(page);

  const opener = main(page).getByRole("button", { name: "Add role" }).first();
  await opener.click();
  const add = page.getByRole("dialog", { name: "Add role" });
  await expect(add.getByRole("textbox", { name: "Name" })).toBeFocused();
  await expectAccessible(page);
  await add.getByRole("textbox", { name: "Name" }).fill(name);
  await add.getByRole("button", { name: "Add role" }).click();
  await expect(add).toBeHidden();
  const row = rowOf(page, name);
  await expect(row).toContainText("Reads content; can't change anything");
  await expect(row.getByRole("link", { name: "0 people" })).toBeVisible();

  const edit = row.getByRole("button", { name: `Edit ${name}`, exact: true });
  await edit.click();
  const dialog = page.getByRole("dialog", { name: "Edit role" });
  await expect(dialog.getByRole("textbox", { name: "Name" })).toHaveValue(name);
  await expectAccessible(page);
  await dialog.getByRole("radio", { name: "Write their own" }).check();
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog).toBeHidden();
  await expect(row).toContainText("Writes their own content; can't publish");
  await expect(edit).toBeFocused();

  // Delete asks first, says nobody has it, and the row goes once it's done.
  await row.getByRole("button", { name: `Delete ${name}`, exact: true }).click();
  const confirm = page.getByRole("dialog", { name: `Delete the ${name} role?` });
  await expect(confirm).toContainText("Nobody has it, and it can't be undone.");
  await expectAccessible(page);
  await confirm.getByRole("button", { name: `Delete ${name}`, exact: true }).click();
  await expect(confirm).toBeHidden();
  await expect(row).toHaveCount(0);
  await expect(main(page).getByRole("status").filter({ hasText: `Deleted the ${name} role.` })).toHaveCount(1);
  await expect(page.getByRole("heading", { level: 1, name: "Roles" })).toBeFocused();
  await expectAccessible(page);
});

test("a role somebody has can't be deleted, and says why", async ({ page, admin }) => {
  const name = uniqueTitle("Held");
  const slug = await newRole(admin, name);
  await newUser(admin, slug);
  await signIn(page, "admin");
  await page.goto("/admin/settings/roles/");
  const row = rowOf(page, name);
  await expect(row.getByRole("link", { name: "1 person" })).toBeVisible();
  await expect(row).toContainText("1 person has this role. Give them another role first.");
  await expect(row.getByRole("button", { name: `Delete ${name}`, exact: true })).toHaveCount(0);
  await row.getByRole("button", { name: `Edit ${name}`, exact: true }).click();
  await expect(page.getByRole("dialog", { name: "Edit role" })).toContainText("Changes what 1 person can do, from their next click.");
  await expectAccessible(page);
  // The server holds the line the screen draws.
  const refused = await admin.delete(`/api/admin/roles/${slug}`);
  expect(refused.status()).toBe(409);
  expect(await refused.text()).toContain("Give them another role first.");
});

test("abilities changed under the same role show the banner at next focus", async ({ page, admin, newContext }) => {
  const name = uniqueTitle("Reader");
  const user = await newUser(admin, await newRole(admin, name));
  const theirs = await (await newContext()).newPage();
  await signIn(theirs, user);
  await theirs.goto("/admin/collections/articles/");
  // The h1 is named from the schemas, set together with access (loadFor): named, access is known.
  await expect(main(theirs).getByRole("heading", { level: 1, name: "Articles" })).toBeVisible();
  await expect(main(theirs).getByRole("link", { name: /^Add new/ })).toHaveCount(0);

  // An Admin lets the role write: same role, more it can do.
  await signIn(page, "admin");
  await page.goto("/admin/settings/roles/");
  await rowOf(page, name).getByRole("button", { name: `Edit ${name}`, exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Edit role" });
  await dialog.getByRole("radio", { name: "Write their own" }).check();
  const saved = page.waitForResponse((r) => r.request().method() === "PUT" && new URL(r.url()).pathname.startsWith("/api/admin/roles/"));
  await dialog.getByRole("button", { name: "Save" }).click();
  expect((await saved).status()).toBe(200);

  await theirs.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
  await expect(theirs.getByText("What your role can do has changed. The admin shows what you can do now.")).toBeVisible();
  await expect(main(theirs).getByRole("link", { name: /^Add new/ }).first()).toBeVisible();
});

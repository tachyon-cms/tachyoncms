import type { APIRequestContext, Page } from "@playwright/test";
import { apiAs, expect, expectAccessible, managerRole, newUser, signIn, test, uniqueTitle } from "./fixtures.ts";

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
  // D22: focus goes to the next row's first action, else the heading. Which one depends on the
  // roles other tests (and other workers) have made that sort after this one.
  const slug = name.toLowerCase().replace(/[^a-z0-9]+/g, "_");
  await expect
    .poll(() =>
      page.evaluate((deleted) => {
        const a = document.activeElement as HTMLElement;
        if (a.tagName === "H1" && a.textContent === "Roles") return "heading";
        const row = a.closest("tr");
        return row && row.querySelector("button") === a && (a.dataset.role ?? "") > deleted ? "next row" : `${a.tagName} ${a.textContent?.trim().slice(0, 60)}`;
      }, slug),
    )
    .toMatch(/^(heading|next row)$/);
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
  await expect(theirs.locator(".reload").getByText("What your role can do has changed. The admin shows what you can do now.")).toBeVisible();
  await expect(main(theirs).getByRole("link", { name: /^Add new/ }).first()).toBeVisible();
});

test("a manager who isn't an Admin gives no more than their own role, and views a bigger one", async ({ page, admin }) => {
  const manager = await newUser(admin, await managerRole(admin));
  const big = uniqueTitle("Big");
  const bigSlug = await newRole(admin, big, { content: "all", schemas: true, users: false });
  await signIn(page, manager);
  await page.goto("/admin/settings/roles/");
  await expect(main(page).getByRole("table", { name: "Built in" })).toBeVisible();
  await expectAccessible(page);

  // Add role: what their role can't do is disabled, with why.
  await main(page).getByRole("button", { name: "Add role" }).first().click();
  const add = page.getByRole("dialog", { name: "Add role" });
  const why = /You can't give more than your own role can do\./;
  for (const past of [add.getByRole("radio", { name: "Write and publish anything" }), add.getByRole("checkbox", { name: "Change content types" })]) {
    await expect(past).toBeDisabled();
    await expect(past).toHaveAccessibleDescription(why);
  }
  await expect(add.getByRole("radio", { name: "Write their own" })).toBeEnabled();
  await add.getByRole("button", { name: "Cancel" }).click();
  await expect(add).toBeHidden();

  // A role that does more than theirs: View only, read-only, and the server agrees.
  const row = rowOf(page, big);
  await expect(row.getByRole("button", { name: `Edit ${big}`, exact: true })).toHaveCount(0);
  await expect(row.getByRole("button", { name: `Delete ${big}`, exact: true })).toHaveCount(0);
  await row.getByRole("button", { name: `View ${big}`, exact: true }).click();
  const view = page.getByRole("dialog", { name: "View role" });
  await expect(view).toContainText("Only an Admin can change this role.");
  await expect(view.getByRole("textbox", { name: "Name" })).not.toBeEditable();
  await expect(view.getByRole("button", { name: "Save" })).toHaveCount(0);
  await expectAccessible(page);
  const theirs = await apiAs(manager.email);
  try {
    const forced = await theirs.put(`/api/admin/roles/${bigSlug}`, { data: { name: big, abilities: { content: "read", schemas: false, users: false } } });
    expect(forced.status()).toBe(403);
  } finally {
    await theirs.dispose();
  }
});

test("a manager who takes Users from their own role is warned, then loses the screen", async ({ page, admin }) => {
  const role = await managerRole(admin);
  const manager = await newUser(admin, role);
  await signIn(page, manager);
  const nav = page.getByRole("navigation", { name: "Main" });
  await expect(nav.getByRole("link", { name: "Users", exact: true })).toHaveCount(1);
  await page.goto("/admin/settings/roles/");
  const name = `People manager ${role}`;
  await rowOf(page, name).getByRole("button", { name: `Edit ${name}`, exact: true }).click();
  const dialog = page.getByRole("dialog", { name: "Edit role" });
  const users = dialog.getByRole("checkbox", { name: "Manage people and roles" });
  await users.uncheck();
  await expect(users).toHaveAccessibleDescription(/This is your own role\. Without this, you lose this screen/);
  const saved = page.waitForResponse((r) => r.request().method() === "PUT" && new URL(r.url()).pathname === `/api/admin/roles/${role}`);
  await dialog.getByRole("button", { name: "Save" }).click();
  expect((await saved).status()).toBe(200);

  // D19 at once: the permission text, its heading focused, and no Users or Roles to go to.
  await expect(main(page)).toContainText("You don't have permission to manage users.");
  await expect(main(page).getByRole("heading", { level: 1, name: "Roles" })).toBeFocused();
  await expect(main(page).getByRole("table")).toHaveCount(0);
  await expect(nav.getByRole("link", { name: "Users", exact: true })).toHaveCount(0);
  await expect(nav.getByRole("link", { name: "Roles", exact: true })).toHaveCount(0);
});

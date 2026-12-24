import type { APIRequestContext, Page } from "@playwright/test";
import { expect, expectAccessible, newUser, signIn, test, uniqueTitle } from "./fixtures.ts";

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
});

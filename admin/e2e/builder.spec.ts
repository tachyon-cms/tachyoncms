import { expect, expectAccessible, signIn, test } from "./fixtures.ts";

test.describe("the builder", { tag: "@cross" }, () => {
  test("Add field picks a type, asks its short form, and closes", async ({ page }) => {
    await signIn(page, "admin");
    await page.goto("/admin/content-types/edit/articles/?tab=fields");
    await expect(page.getByRole("heading", { name: "Articles › Edit fields", level: 1 })).toBeVisible();
    const open = page.getByRole("button", { name: "Add field" });
    await open.click();
    const dialog = page.getByRole("dialog", { name: "Add a field to Articles" });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("group")).toHaveCount(5);
    await expect(dialog.getByRole("radio", { name: "Text", exact: true })).toBeChecked();
    // The e2e install has a collection holding files, so Image or file is on.
    await expect(dialog.getByRole("radio", { name: "Image or file" })).toBeEnabled();
    await expectAccessible(page);

    await dialog.getByRole("radio", { name: "Dropdown" }).check();
    await dialog.getByRole("button", { name: "Add field" }).click();
    // A label and choices are needed, and each says so on the field.
    await expect(dialog.getByRole("textbox", { name: "Label" })).toBeFocused();
    await expect(dialog.getByText("Label is required")).toBeVisible();
    await expect(dialog.getByText("Choices is required")).toBeVisible();
    await expectAccessible(page);

    await dialog.getByRole("textbox", { name: "Label" }).fill("Café size");
    await expect(dialog.getByText("cafeSize", { exact: true })).toBeVisible();
    await dialog.getByRole("textbox", { name: "Choices" }).fill("Small\nLarge");
    await dialog.getByRole("button", { name: "Add field" }).click();
    await expect(dialog).toBeHidden();

    // Cancel closes it too.
    await open.click();
    await expect(dialog).toBeVisible();
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();
  });
});

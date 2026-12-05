import type { APIRequestContext, Page } from "@playwright/test";
import { expect, expectAccessible, type Role, signIn, test, uniqueTitle } from "./fixtures.ts";

/** A field's control by its label, "(required)" or not. */
const field = (page: Page, name: string) => page.getByLabel(new RegExp(`^${name}(\\s\\(required\\))?$`));
// Create on a new document, Save on a stored one.
const save = (page: Page) => page.getByRole("button", { name: /^(Save|Create)$/ });
const tab = (page: Page, name: string | RegExp) => page.getByRole("tab", { name });
const details = (page: Page) => page.getByRole("button", { name: "Details" });
const summary = (page: Page) => page.locator(".summary");

/** A layout made through the API, opened on its edit screen by `role`. */
async function openNew(page: Page, admin: APIRequestContext, data: Record<string, unknown> = {}, role: Role = "admin") {
  const res = await admin.post("/api/layouts", { data: { title: uniqueTitle("Layout"), needed: "yes", ...data } });
  expect(res.status(), await res.text()).toBe(201);
  const { id } = (await res.json()) as { id: string };
  await signIn(page, role);
  await page.goto(`/admin/collections/layouts/${id}/`);
  await expect(field(page, "Title")).toBeVisible();
}

test.describe("layout, conditions and errors", { tag: "@cross" }, () => {
  test("error mapping into a closed tab and a collapsed row; summary link focuses the field", async ({ page }) => {
    await signIn(page, "admin");
    await page.goto("/admin/collections/layouts/new/");
    await field(page, "Title").fill(uniqueTitle("Layout"));
    await field(page, "Needed").fill("yes");
    await tab(page, "Meta").click();
    await field(page, "Code").fill("toolong");
    await tab(page, "Main").click();
    await details(page).click();
    await field(page, "Email").fill("not an email");
    await details(page).click();
    await expect(field(page, "Email")).toBeHidden();

    await save(page).click();
    await expect(summary(page)).toBeFocused();
    const links = summary(page).getByRole("link");
    await expect(links).toHaveText(["Code: must be at most 3 characters", "Email: expected an email address"]);
    // Saving opened both, and the tab says it holds an error.
    await expect(tab(page, "Meta (has errors)")).toHaveAttribute("aria-selected", "true");
    await expect(details(page)).toHaveAttribute("aria-expanded", "true");
    await expect(field(page, "Code")).toHaveAttribute("aria-invalid", "true");
    await expectAccessible(page);

    // Closed again, a link opens what holds its field and focuses it.
    await details(page).click();
    await tab(page, "Main").click();
    await links.nth(1).click();
    await expect(details(page)).toHaveAttribute("aria-expanded", "true");
    await expect(field(page, "Email")).toBeFocused();
    await links.nth(0).click();
    await expect(tab(page, /^Meta/)).toHaveAttribute("aria-selected", "true");
    await expect(field(page, "Code")).toBeFocused();

    // Editing a field clears its error, and the tab's mark with it.
    await field(page, "Code").fill("ok");
    await expect(field(page, "Code")).not.toHaveAttribute("aria-invalid", "true");
    // Exactly "Meta": a name still saying "(has errors)" would also match the bare word.
    await expect(page.getByRole("tab", { name: "Meta", exact: true })).toBeVisible();
  });

  test("conditions hide and show live", async ({ page }) => {
    await signIn(page, "admin");
    await page.goto("/admin/collections/layouts/new/");
    await expect(field(page, "Fancy")).toHaveCount(0);
    await expect(field(page, "Needed")).toBeVisible();
    await field(page, "Kind").selectOption("fancy");
    await expect(field(page, "Fancy")).toBeVisible();
    await expect(field(page, "Needed")).toHaveCount(0);
    await field(page, "Kind").selectOption("plain");
    await expect(field(page, "Fancy")).toHaveCount(0);
    await field(page, "Needed").fill("kept");
    await field(page, "Kind").selectOption("fancy");
    await field(page, "Kind").selectOption("plain");
    await expect(field(page, "Needed")).toHaveValue("kept");

    // A required field a condition hides isn't checked here, but the server still refuses it
    // (#454): its error is listed by label, with nothing to link to.
    await field(page, "Needed").fill("");
    await field(page, "Kind").selectOption("fancy");
    await field(page, "Title").fill(uniqueTitle("Fancy"));
    await save(page).click();
    await expect(summary(page)).toBeFocused();
    await expect(summary(page).getByRole("listitem")).toHaveText([/^Needed: /]);
    await expect(summary(page).getByRole("link")).toHaveCount(0);
  });

  test("sidebar-positioned fields sit under the publish box, save and reload", async ({ page }) => {
    await signIn(page, "admin");
    await page.goto("/admin/collections/layouts/new/");
    const side = page.locator(".side").getByLabel("Side");
    await expect(side).toBeVisible();
    // Under the publish box, beside the other fields.
    const publish = page.getByRole("group", { name: "Publish" });
    const [box, under, title] = [await publish.boundingBox(), await side.boundingBox(), await field(page, "Title").boundingBox()];
    expect(under!.y).toBeGreaterThan(box!.y + box!.height);
    expect(under!.x).toBeGreaterThanOrEqual(box!.x);
    expect(box!.x).toBeGreaterThan(title!.x + title!.width);
    await field(page, "Title").fill(uniqueTitle("Side"));
    await field(page, "Needed").fill("yes");
    await side.fill("on the side");
    await save(page).click();
    await expect(page).toHaveURL(/\/layouts\/[0-9a-f-]{36}\/$/);
    await page.reload();
    await expect(page.locator(".side").getByLabel("Side")).toHaveValue("on the side");
  });

  test("a field that can be read but not changed is read-only in a row and in a tab", async ({ page, admin }) => {
    // An Editor: an Admin passes every field rule.
    await openNew(page, admin, { locked: "L", meta: { frozen: "F" } }, "editor");
    await expect(field(page, "Locked")).toHaveValue("L");
    await expect(field(page, "Locked")).toHaveAttribute("aria-readonly", "true");
    await expect(field(page, "First")).not.toHaveAttribute("aria-readonly", "true");
    await tab(page, "Meta").click();
    await expect(field(page, "Frozen")).toHaveValue("F");
    await expect(field(page, "Frozen")).toHaveAttribute("aria-readonly", "true");
  });

  test("a named tab and a group missing from the stored document open unchanged", async ({ page, admin }) => {
    await openNew(page, admin);
    await expect(save(page)).toBeDisabled();
    await tab(page, "Meta").click();
    await field(page, "Code").fill("abc");
    await expect(save(page)).toBeEnabled();
    await save(page).click();
    await expect(page.getByRole("status").filter({ hasText: "Saved." })).toBeVisible();
    await page.reload();
    await tab(page, "Meta").click();
    await expect(field(page, "Code")).toHaveValue("abc");
  });
});

import type { Page } from "@playwright/test";
import { PASSWORD, accountMenu, expect, expectAccessible, newUser, signIn, test } from "./fixtures.ts";

/** Opens Your account from the top bar's menu, as anyone signed in can. */
async function openAccount(page: Page) {
  await accountMenu(page).click();
  await page.getByRole("link", { name: "Your account" }).click();
  await expect(page).toHaveURL(/\/admin\/account\/$/);
  await expect(page.getByRole("heading", { level: 1, name: "Your account" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Profile" })).toHaveAttribute("aria-current", "page");
}

const expiredDialog = (page: Page) => page.getByRole("dialog", { name: "Your session has expired" });

test("an email change with a wrong current password, then the right one", async ({ page, admin, newContext }) => {
  const user = await newUser(admin, "author");
  // A second browser signed in as the same person, whose session the change ends.
  const other = await (await newContext()).newPage();
  await signIn(other, user);
  await signIn(page, user);
  await openAccount(page);

  const email = page.getByRole("textbox", { name: "Email" });
  await expect(email).toHaveValue(user.email);
  const changed = user.email.replace("@", "+new@");
  await email.fill(changed);
  const current = page.getByLabel("Current password");
  await current.fill("not-the-password");
  await page.getByRole("button", { name: "Save", exact: true }).click();
  await expect(current).toHaveAttribute("aria-invalid", "true");
  // Said under the field, the one its aria-describedby names; the error summary says it too.
  await expect(page.locator(`[id="${await current.getAttribute("aria-describedby")}"]`)).toContainText("That password isn't right");

  await current.fill(PASSWORD);
  const saved = page.waitForResponse((r) => r.request().method() === "PATCH" && new URL(r.url()).pathname === `/api/users/${user.id}`);
  await page.getByRole("button", { name: "Save", exact: true }).click();
  expect((await saved).status()).toBe(200);
  await expect(current).toBeHidden();
  await expect(email).toHaveValue(changed);

  // The other session is gone: its next click that reads anything asks to sign in again.
  await accountMenu(other).click();
  await other.getByRole("link", { name: "Your account" }).click();
  await expect(expiredDialog(other)).toBeVisible();
});

for (const role of ["editor", "viewer"] as const)
  test(`every signed-in role reaches Your account: ${role}`, async ({ page, admin }) => {
    const user = await newUser(admin, role);
    await signIn(page, user);
    await openAccount(page);
    await expect(page.getByRole("textbox", { name: "Name" })).toHaveValue(user.name);
    await expect(page.getByText("You don't have permission", { exact: false })).toHaveCount(0);
  });

test("Your account passes axe in each state", async ({ page, admin }) => {
  const user = await newUser(admin, "author");
  await signIn(page, user);
  await openAccount(page);
  await page.getByRole("textbox", { name: "Email" }).fill(user.email.replace("@", "+axe@"));
  await expect(page.getByLabel("Current password")).toBeVisible();
  await expectAccessible(page);

  // Q6: a schema list without users, so the profile is text only.
  await page.route("**/api/admin/collections", async (route) => {
    const response = await route.fetch();
    const json = (await response.json()) as { docs: { schema: { slug: string } }[] };
    await route.fulfill({ response, json: { ...json, docs: json.docs.filter((d) => d.schema.slug !== "users") } });
  });
  // The box holds an unsaved email, so the reload asks first; this says leave.
  page.once("dialog", (d) => void d.accept());
  await page.reload();
  await expect(page.getByText("Your profile has fields you can't see here.", { exact: false })).toBeVisible();
  await expect(page.getByRole("textbox")).toHaveCount(0);
  await expectAccessible(page);
});

test("a password change signs the other context out", async ({ page, admin, newContext }) => {
  const user = await newUser(admin, "author");
  // A second browser signed in as the same person, whose session the change ends.
  const other = await (await newContext()).newPage();
  await signIn(other, user);
  await signIn(page, user);
  await openAccount(page);
  await page.getByRole("link", { name: "Password and sessions" }).click();
  await expect(page).toHaveURL(/\/admin\/account\/security\/$/);
  await expect(page.getByRole("link", { name: "Password and sessions" })).toHaveAttribute("aria-current", "page");
  await expect(page.getByText("When you change it, your other session ends and every preview and share link you made ends.")).toBeVisible();
  await expectAccessible(page);

  const current = page.getByLabel("Current password", { exact: true });
  const fresh = page.getByLabel("New password", { exact: true });
  await current.fill("not-the-password");
  await fresh.fill("a-brand-new-passphrase");
  await page.getByRole("button", { name: "Change password" }).click();
  await expect(current).toHaveAttribute("aria-invalid", "true");
  await expect(page.locator(`[id="${await current.getAttribute("aria-describedby")}"]`)).toContainText("That password isn't right");
  await expectAccessible(page);

  await current.fill(PASSWORD);
  const changed = page.waitForResponse((r) => r.request().method() === "POST" && new URL(r.url()).pathname === "/api/auth/password");
  await page.getByRole("button", { name: "Change password" }).click();
  expect((await changed).status()).toBe(204);
  // Shown by the banner, said by the one live region (a visually hidden status), not twice.
  const changedText = "Password changed. Your other sessions ended, your API keys were revoked and your preview and share links ended.";
  await expect(page.locator(".banner").getByText(changedText)).toBeVisible();
  await expect(page.getByRole("status").filter({ hasText: changedText })).toHaveCount(1);
  await expect(current).toHaveValue("");
  await expect(fresh).toHaveValue("");
  await expect(page.getByText("When you change it, every preview and share link you made ends.")).toBeVisible();

  // The other session is gone: its next click that reads anything asks to sign in again.
  await accountMenu(other).click();
  await other.getByRole("link", { name: "Your account" }).click();
  await expect(expiredDialog(other)).toBeVisible();
});

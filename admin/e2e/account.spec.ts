import { request, type Page, type Response } from "@playwright/test";
import { BASE, PASSWORD, accountMenu, expect, expectAccessible, newUser, signIn, test } from "./fixtures.ts";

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

/** Opens Password and sessions from Your account. */
async function openSecurity(page: Page) {
  await openAccount(page);
  await page.getByRole("link", { name: "Password and sessions" }).click();
  await expect(page).toHaveURL(/\/admin\/account\/security\/$/);
}
const sessionsTable = (page: Page) => page.getByRole("region", { name: "Where you're signed in" });

test("ending another session gives that context the re-sign-in dialog", async ({ page, admin, newContext }) => {
  const user = await newUser(admin, "author");
  const other = await (await newContext()).newPage();
  await signIn(other, user);
  await signIn(page, user);
  await openSecurity(page);

  const table = sessionsTable(page);
  await expect(table.getByRole("row")).toHaveCount(3); // the header, this one and the other
  await expect(table.getByRole("row").filter({ hasText: "This device" })).toHaveCount(1);
  const endOther = table.getByRole("button", { name: /^End session / });
  await endOther.click();
  const confirm = page.getByRole("dialog", { name: /^End the session on / });
  await expect(confirm).toBeVisible();
  await expect(confirm.getByRole("heading")).toBeFocused();
  const ended = page.waitForResponse((r) => r.request().method() === "DELETE" && new URL(r.url()).pathname.startsWith("/api/auth/sessions/"));
  await confirm.getByRole("button", { name: "End session" }).click();
  expect((await ended).status()).toBe(204);
  await expect(confirm).toBeHidden();
  await expect(table.getByRole("row")).toHaveCount(2);
  await expect(page.getByRole("status").filter({ hasText: /^Ended the session on / })).toHaveCount(1);
  await expect(page.getByText("When you change it, every preview and share link you made ends.")).toBeVisible();

  await accountMenu(other).click();
  await other.getByRole("link", { name: "Your account" }).click();
  await expect(expiredDialog(other)).toBeVisible();
});

test("the sessions dialogs pass axe", async ({ page, admin, newContext }) => {
  const user = await newUser(admin, "author");
  for (let i = 0; i < 2; i++) await signIn(await (await newContext()).newPage(), user);
  await signIn(page, user);
  await openSecurity(page);
  const table = sessionsTable(page);
  await expect(table.getByRole("row")).toHaveCount(4);
  await expectAccessible(page);

  const opener = table.getByRole("button", { name: /^End session / }).first();
  await opener.click();
  const one = page.getByRole("dialog", { name: /^End the session on / });
  await expect(one).toBeVisible();
  await expectAccessible(page);
  await one.getByRole("button", { name: "Cancel" }).click();
  await expect(one).toBeHidden();
  await expect(opener).toBeFocused();

  await page.getByRole("button", { name: "End all other sessions" }).click();
  const all = page.getByRole("dialog", { name: "End your 2 other sessions?" });
  await expect(all).toBeVisible();
  await expectAccessible(page);
  await all.getByRole("button", { name: "End all other sessions" }).click();
  await expect(all).toBeHidden();
  await expect(table.getByRole("row")).toHaveCount(2);
  await expect(page.getByRole("status").filter({ hasText: "Ended your 2 other sessions." })).toHaveCount(1);
  await expect(page.getByRole("heading", { name: "Where you're signed in" })).toBeFocused();
  await expectAccessible(page);
});

/** Gone from everywhere once its dialog has closed: the markup, any field's value, history and
 * storage. Compared in the page, so the key is never printed. */
async function expectKeyGone(page: Page, key: string) {
  const kept = await page.evaluate(
    (k) =>
      [
        new XMLSerializer().serializeToString(document),
        ...[...document.querySelectorAll("input, textarea")].map((i) => (i as HTMLInputElement).value),
        JSON.stringify(history.state),
        JSON.stringify(localStorage),
        JSON.stringify(sessionStorage),
      ].some((s) => s?.includes(k)),
    key,
  );
  expect(kept, "the key stays somewhere after its dialog closed").toBe(false);
}

/** Opens API keys from Your account. */
async function openKeys(page: Page) {
  await openAccount(page);
  await page.getByRole("link", { name: "API keys" }).click();
  await expect(page).toHaveURL(/\/admin\/account\/keys\/$/);
  await expect(page.getByRole("link", { name: "API keys" })).toHaveAttribute("aria-current", "page");
}

test("you add an API key from Your account, and the form passes axe", async ({ page, admin }) => {
  const user = await newUser(admin, "author");
  await signIn(page, user);
  await openKeys(page);
  const main = page.getByRole("main");
  await expect(main.getByText("No API keys yet. Add one for a build script or a server that reads your content.")).toBeVisible();
  await expectAccessible(page);

  const opener = main.getByRole("button", { name: "Add key" });
  await opener.click();
  const form = page.getByRole("dialog", { name: "Add an API key" });
  const name = form.getByRole("textbox", { name: "Name" });
  await expect(name).toBeFocused();
  // An Author doesn't manage users, so the everything choice isn't offered.
  await expect(form.getByRole("radio")).toHaveCount(0);
  await expectAccessible(page);

  // Nothing ticked: refused before sending, said where its aria-describedby points.
  await name.fill("Website build");
  await form.getByRole("button", { name: "Add key" }).click();
  const what = form.getByRole("group", { name: "What can it do?" });
  await expect(form.locator(`[id="${await what.getAttribute("aria-describedby")}"]`)).toHaveText("Pick at least one thing this key can do.");
  await expectAccessible(page);

  // Write includes Read and Read drafts: they show ticked and can't be changed.
  await form
    .getByRole("checkbox", {
      name: "All content (and any added later) Write",
      exact: true,
    })
    .check();
  for (const column of ["Read", "Read drafts"]) {
    const implied = form.getByRole("checkbox", {
      name: `All content (and any added later) ${column}`,
      exact: true,
    });
    await expect(implied).toBeChecked();
    await expect(implied).toBeDisabled();
  }
  const created = page.waitForResponse((r) => r.request().method() === "POST" && new URL(r.url()).pathname === "/api/auth/keys");
  await form.getByRole("button", { name: "Add key" }).click();
  const answer = await created;
  expect(answer.status()).toBe(201);
  expect(answer.request().postDataJSON()).toMatchObject({
    name: "Website build",
    scopes: ["*:write"],
  });
  await expect(form).toBeHidden();
  // Kept out of every message: compared, never printed.
  const { key } = (await answer.json()) as { key: string };

  // The secret, once (D17): focused and selected, and no way out until it's copied.
  const shown = page.getByRole("dialog", { name: "Copy your new key" });
  const field = shown.getByRole("textbox", { name: "Your new key" });
  await expect(field).toBeFocused();
  expect((await field.inputValue()) === key, "the dialog shows the key the server made").toBe(true);
  // Safari selects a frame after focus, so wait for it rather than read it once.
  await expect.poll(() => field.evaluate((el: HTMLInputElement) => el.selectionStart === 0 && el.selectionEnd === el.value.length)).toBe(true);
  await expect(shown.getByText("This is the only time you'll see it.", { exact: false })).toBeVisible();
  await expect(shown.getByRole("button", { name: "Close" })).toHaveCount(0);
  await expectAccessible(page);
  await page.keyboard.press("Escape");
  await expect(shown).toBeVisible();
  // A browser's clipboard needs a permission the test can't give every engine; this stands in.
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { value: { writeText: async () => {} }, configurable: true }));
  await shown.getByRole("button", { name: "Copy" }).click();
  await expect(shown.getByRole("status")).toHaveText("Copied");
  await expect(shown.getByRole("button", { name: "Close" })).toBeVisible();
  await expectAccessible(page);
  await field.focus();
  await page.keyboard.press("Escape");
  await expect(shown).toBeHidden();
  await expect(opener).toBeFocused();
  await expectKeyGone(page, key);
  const table = page.getByRole("region", { name: "API keys" });
  const row = table.getByRole("row").filter({ hasText: "Website build" });
  await expect(row.getByRole("cell", { name: "All content: write", exact: true })).toBeVisible();
  await expect(page.getByRole("status").filter({ hasText: "Added the key Website build." })).toHaveCount(1);
  await expectAccessible(page);
});

test("an Admin's key form offers everything you can do", async ({ page, admin }) => {
  const user = await newUser(admin, "admin");
  await signIn(page, user);
  await openKeys(page);
  await page.getByRole("main").getByRole("button", { name: "Add key" }).click();
  const form = page.getByRole("dialog", { name: "Add an API key" });
  const everything = form.getByRole("radio", {
    name: "Everything you can do, including content types and people",
  });
  await everything.check();
  await expect(form.getByRole("checkbox")).toHaveCount(0);
  await expect(form.locator(`[id="${await everything.getAttribute("aria-describedby")}"]`)).toHaveText(
    "Anyone holding this key can do everything you can. Prefer the ticks for a script.",
  );
  await expectAccessible(page);
  await form.getByRole("button", { name: "Cancel" }).click();
  await expect(form).toBeHidden();
});

/** Shows the secret dialog's key closed with "I've copied it", and hands back the key, which
 * stays out of every message: compared, never printed. */
async function takeKey(page: Page, answer: Promise<Response>) {
  const res = await answer;
  expect(res.status()).toBe(201);
  const { key } = (await res.json()) as { key: string };
  const shown = page.getByRole("dialog", { name: "Copy your new key" });
  expect((await shown.getByRole("textbox", { name: "Your new key" }).inputValue()) === key, "the dialog shows the key the server made").toBe(true);
  await shown.getByRole("button", { name: "I've copied it" }).click();
  await expect(shown).toBeHidden();
  return key;
}

/** Adds a key that reads all content (`*:read`), which covers the seeded articles. */
async function addKey(page: Page, name: string) {
  await page.getByRole("main").getByRole("button", { name: "Add key" }).click();
  const form = page.getByRole("dialog", { name: "Add an API key" });
  await form.getByRole("textbox", { name: "Name" }).fill(name);
  await form.getByRole("checkbox", { name: "All content (and any added later) Read", exact: true }).check();
  const created = page.waitForResponse((r) => r.request().method() === "POST" && new URL(r.url()).pathname === "/api/auth/keys");
  await form.getByRole("button", { name: "Add key" }).click();
  return takeKey(page, created);
}

test("a revoked key gets a 401, and a rotated key's old secret does too", async ({ page, admin }) => {
  const user = await newUser(admin, "author");
  await signIn(page, user);
  await openKeys(page);
  // Two keys: a revoked one can't be rotated.
  const doomed = await addKey(page, "Old script");
  const kept = await addKey(page, "Deploy bot");
  // No cookie and no Origin: only the key says who's asking.
  const api = await request.newContext({ baseURL: BASE, ignoreHTTPSErrors: true });
  const read = async (key: string) => (await api.get("/api/articles?limit=1", { headers: { authorization: `Bearer ${key}` } })).status();
  expect(await read(doomed)).toBe(200);
  expect(await read(kept)).toBe(200);
  // A read-only key can't write, though its owner can: the scope is checked before the body (D24).
  const write = await api.post("/api/articles", { headers: { authorization: `Bearer ${kept}` }, data: { title: "Not allowed" } });
  expect(write.status()).toBe(403);

  const table = page.getByRole("region", { name: "API keys" });
  await expect(table.getByRole("row")).toHaveCount(3);
  await expectAccessible(page);
  const revoke = table.getByRole("button", { name: "Revoke Old script", exact: true });
  await revoke.click();
  const confirmRevoke = page.getByRole("dialog", { name: "Revoke Old script?" });
  await expect(confirmRevoke.getByRole("heading")).toBeFocused();
  await expect(confirmRevoke.getByText("Anything using it stops working at once, and any share links it made end.")).toBeVisible();
  await expectAccessible(page);
  // Cancel gives the focus back to the row's button.
  await confirmRevoke.getByRole("button", { name: "Cancel" }).click();
  await expect(confirmRevoke).toBeHidden();
  await expect(revoke).toBeFocused();
  await revoke.click();
  const revoked = page.waitForResponse((r) => r.request().method() === "DELETE" && new URL(r.url()).pathname.startsWith("/api/auth/keys/"));
  await confirmRevoke.getByRole("button", { name: "Revoke key" }).click();
  expect((await revoked).status()).toBe(204);
  await expect(confirmRevoke).toBeHidden();
  await expect(table.getByRole("row")).toHaveCount(2);
  await expect(page.getByRole("status").filter({ hasText: "Revoked the key Old script." })).toHaveCount(1);
  expect(await read(doomed)).toBe(401);

  const rotate = table.getByRole("button", { name: "Rotate Deploy bot", exact: true });
  await rotate.click();
  const confirmRotate = page.getByRole("dialog", { name: "Rotate Deploy bot?" });
  await expect(
    confirmRotate.getByText("The key in use now stops working at once, and any share links it made end. Put the new one in place straight away."),
  ).toBeVisible();
  await expectAccessible(page);
  const rotated = page.waitForResponse((r) => r.request().method() === "POST" && /^\/api\/auth\/keys\/[^/]+\/rotate$/.test(new URL(r.url()).pathname));
  await confirmRotate.getByRole("button", { name: "Rotate key" }).click();
  await expect(confirmRotate).toBeHidden();
  const fresh = await takeKey(page, rotated);
  expect(fresh === kept, "the rotated key is a new one").toBe(false);
  await expectKeyGone(page, fresh);
  // The new row's Rotate takes the focus back, and the old key has stopped.
  await expect(table.getByRole("button", { name: "Rotate Deploy bot", exact: true })).toBeFocused();
  await expect(page.getByRole("status").filter({ hasText: "Rotated the key Deploy bot." })).toHaveCount(1);
  expect(await read(fresh)).toBe(200);
  expect(await read(kept)).toBe(401);
  await expectAccessible(page);
  await api.dispose();
});

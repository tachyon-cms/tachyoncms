import { ADMIN, BASE, PASSWORD, expect, expectAccessible, ownInstall, test } from "./fixtures.ts";

// The `setup` project runs this first, on the shared server, and its Admin is the one every
// other test signs in with. Any other project gets an empty install of its own.
test("an empty install opens on setup, and setup signs you in", { tag: "@cross" }, async ({ page, newContext }, info) => {
  const own = info.project.name === "setup" ? undefined : await ownInstall();
  const base = own?.base ?? BASE;
  try {
    await page.goto(`${base}/admin/`);
    await expect(page).toHaveURL(`${base}/admin/setup/`);
    await expect(page.getByRole("heading", { name: "Your account" })).toBeVisible();
    await expectAccessible(page);

    await page.getByLabel("Name").fill(ADMIN.name);
    await page.getByLabel("Email").fill(ADMIN.email);
    await page.getByLabel("Password", { exact: true }).fill(PASSWORD);
    await page.getByRole("button", { name: "Create account" }).click();
    await expect(page).toHaveURL(`${base}/admin/`);
    await expect(page.getByRole("button", { name: "Sign out" })).toBeVisible();

    // Done once: from now on setup sends a newcomer to sign in.
    const other = await (await newContext()).newPage();
    await other.goto(`${base}/admin/setup/`);
    await expect(other).toHaveURL(`${base}/admin/sign-in/`);
  } finally {
    await own?.stop();
  }
});

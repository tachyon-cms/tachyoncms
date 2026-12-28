import { createAccount, expect, expectAccessible, ownInstall, test } from "./fixtures.ts";

// D19: the other two starters, made in order and in the menu. Each is on an install of its own,
// so it runs with the browser projects, not in `setup` ahead of everything.
for (const [name, done, labels] of [
  ["Business", "Your business site is ready to fill in.", ["Media", "Heroes", "Calls to action", "Services", "Team", "Testimonials", "Pages", "Site", "Navigation"]],
  ["Docs", "Your docs are ready to write in.", ["Media", "Sections", "Docs", "Site", "Docs navigation"]],
] as const) {
  test(`setup with ${name}`, async ({ page }) => {
    test.setTimeout(90_000);
    const own = await ownInstall();
    try {
      await page.goto(own.setupLink);
      await createAccount(page);
      await expect(page.getByRole("heading", { name: "Start with" })).toBeFocused();
      await page.getByRole("radio", { name: new RegExp(`^${name}`) }).check();
      await page.getByRole("button", { name: "Finish setup" }).click();
      const progress = page.getByRole("list", { name: `${name} starter progress` });
      await expect(progress).toBeFocused();
      await expect(page.locator("p.done")).toHaveText(done);
      for (const label of labels) await expect(progress.getByRole("listitem").filter({ hasText: label }).first()).toContainText("Added");
      await expectAccessible(page);
      await page.getByRole("button", { name: "Go to the dashboard" }).click();
      await expect(page).toHaveURL(`${own.base}/admin/`);
      const sidebar = page.getByRole("navigation", { name: "Main" });
      for (const label of name === "Business" ? ["Services", "Pages", "Media"] : ["Docs", "Sections", "Media"])
        await expect(sidebar.getByRole("link", { name: label, exact: true })).toBeVisible();
      // The dashboard of a new install, with its starter's content.
      await expectAccessible(page);
    } finally {
      await own.stop();
    }
  });
}

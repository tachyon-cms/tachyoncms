import { ADMIN, PASSWORD, expect, ownInstall, test } from "./fixtures.ts";

// On an install of its own, with the server's default lockout (5): the shared server allows 1000.
test("after five wrong passwords, the sixth try is refused even when it's right", async ({ page }) => {
  const own = await ownInstall({ lockoutAttempts: null });
  try {
    const made = await page.request.post(`${own.base}/api/setup`, {
      data: { ...ADMIN, password: PASSWORD, token: own.setupToken },
      headers: { origin: own.base },
    });
    expect(made.status()).toBe(201);
    await page.goto(`${own.base}/admin/sign-in/`);
    await page.getByLabel("Email").fill(ADMIN.email);
    const password = page.getByLabel("Password", { exact: true });
    const submit = page.getByRole("button", { name: "Sign in" });
    for (let i = 0; i < 5; i++) {
      await password.fill(`${PASSWORD}-wrong-${i}`);
      const answer = page.waitForResponse("**/api/auth/login");
      await submit.click();
      expect((await answer).status()).toBe(401);
      await expect(submit).toBeEnabled();
    }
    // The account is locked for this client now, and the answer says no more than before.
    await password.fill(PASSWORD);
    const answer = page.waitForResponse("**/api/auth/login");
    await submit.click();
    expect((await answer).status()).toBe(401);
    await expect(page.getByText("Email or password is wrong.")).toBeVisible();
    await expect(page).toHaveURL(`${own.base}/admin/sign-in/`);
  } finally {
    await own.stop();
  }
});

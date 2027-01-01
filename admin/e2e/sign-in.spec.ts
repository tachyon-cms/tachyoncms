import { BASE, PASSWORD, accountMenu, expect, expectAccessible, newUser, signIn, signOut, test } from "./fixtures.ts";

test.describe("sign-in", { tag: "@cross" }, () => {
  test("the sign-in page passes axe", async ({ page }) => {
    await page.goto("/admin/sign-in/");
    await expect(page.getByRole("heading", { name: "TachyonCMS" })).toBeVisible();
    await expectAccessible(page);
  });

  // A throwaway account each: every request comes from 127.0.0.1, so wrong passwords add up.
  test("a wrong password says so and puts you back on the password", async ({ page, admin }) => {
    const user = await newUser(admin, "editor");
    await page.goto("/admin/sign-in/");
    await page.getByLabel("Email").fill(user.email);
    const password = page.getByLabel("Password", { exact: true });
    await password.fill(`${PASSWORD}-wrong`);
    await page.getByRole("button", { name: "Sign in" }).click();
    await expect(page.getByText("Email or password is wrong.")).toBeVisible();
    await expect(password).toBeFocused();
    await expect(page).toHaveURL(/\/admin\/sign-in\/$/);
  });

  test("signing out lands on sign-in, and Back doesn't return", async ({ page, admin }) => {
    const user = await newUser(admin, "editor");
    await signIn(page, user);
    await signOut(page);
    await expect(page).toHaveURL(`${BASE}/admin/sign-in/`);
    await page.goBack();
    await expect(accountMenu(page)).toHaveCount(0);
    expect(page.url()).not.toBe(`${BASE}/admin/`);
    expect((await page.request.get("/api/auth/me")).status()).toBe(401);
  });

  test("sign-in goes on to `next` on this admin", async ({ page }) => {
    await page.goto("/admin/sign-in/?next=%2Fadmin%2Fcollections%2Farticles%2F");
    await page.getByLabel("Email").fill("editor@e2e.test");
    await page.getByLabel("Password", { exact: true }).fill(PASSWORD);
    await page.getByRole("button", { name: "Sign in" }).click();
    await expect(page).toHaveURL(`${BASE}/admin/collections/articles/`);
  });

  test("sign-in ignores a `next` on another site", async ({ page }) => {
    await page.goto("/admin/sign-in/?next=https%3A%2F%2Fevil.test%2Fadmin%2F");
    await page.getByLabel("Email").fill("editor@e2e.test");
    await page.getByLabel("Password", { exact: true }).fill(PASSWORD);
    await page.getByRole("button", { name: "Sign in" }).click();
    await expect(page).toHaveURL(`${BASE}/admin/`);
  });

  test("every admin page has a CSP whose nonce is new on each load", async ({ page }) => {
    for (const path of ["/admin/", "/admin/sign-in/", "/admin/setup/"]) {
      const nonces = [];
      for (let i = 0; i < 2; i++) {
        const csp = (await page.request.get(path)).headers()["content-security-policy"];
        expect(csp, path).toContain("default-src 'none'");
        nonces.push(csp?.match(/'nonce-([^']+)'/)?.[1]);
      }
      expect(nonces[0], path).toBeTruthy();
      expect(nonces[0], path).not.toBe(nonces[1]);
    }
  });

  test("a first visit WebKit never commits is made again", async ({ page, browserName }) => {
    test.skip(browserName !== "webkit", "only WebKit stalls a first visit (see revisitStalledFirstVisits)");
    let visits = 0;
    // The first request gets no answer, as in a stalled switch of browsing context group.
    await page.route("**/admin/sign-in/", (route) => (++visits === 1 ? undefined : route.continue()));
    await page.goto("/admin/sign-in/");
    await expect(page.getByLabel("Email")).toBeVisible();
    expect(visits).toBe(2);
  });
});

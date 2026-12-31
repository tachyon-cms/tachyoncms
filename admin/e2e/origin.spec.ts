import { chromium } from "@playwright/test";
import { ADMIN, BASE, PASSWORD, expect, signOut, test } from "./fixtures.ts";
import { API_PORT, HTTPS_PORT } from "./server.ts";

test("off https and localhost, sign-in says why it can't work", async ({ browserName }) => {
  test.skip(browserName !== "chromium", "needs Chromium's --host-resolver-rules");
  // Loopback names count as secure, so a mapped name stands in for a LAN address, and the
  // page is opened on the server itself, without the proxy.
  const browser = await chromium.launch({ args: ["--host-resolver-rules=MAP lan.test 127.0.0.1"] });
  try {
    const page = await browser.newPage();
    await page.goto(`http://lan.test:${API_PORT}/admin/`);
    await expect(page).toHaveURL(`http://lan.test:${API_PORT}/admin/sign-in/?next=%2Fadmin%2F`);
    await expect(page.getByText("Signing in needs https or localhost.")).toContainText(`http://lan.test:${API_PORT}`);
    await expect(page.getByLabel("Email")).toHaveCount(0);
    await page.getByRole("button", { name: "Try anyway" }).click();
    await expect(page.getByLabel("Email")).toBeVisible();
  } finally {
    await browser.close();
  }
});

// A secure context, so the cookie is kept, but not the address the server was told it's at.
test("at an address other than public_url, a refused write names both", async ({ page }) => {
  const base = `https://127.0.0.1:${HTTPS_PORT}`;
  await page.goto(`${base}/admin/sign-in/`);
  await page.getByLabel("Email").fill(ADMIN.email);
  await page.getByLabel("Password", { exact: true }).fill(PASSWORD);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page).toHaveURL(`${base}/admin/`);
  await signOut(page);
  // The words around `public_url` and `[auth] allowed_origins`, which show as code. The one
  // alert that says so: the dashboard lists every type on the shared install, so a type another
  // test deletes meanwhile adds the content-model banner beside it, as it should.
  await expect(page.getByRole("alert").filter({ hasText: "The server expects to be used at" })).toContainText(
    `The server expects to be used at ${BASE}, but this page is at ${base}. Open the admin there, or add this address to public_url or [auth] allowed_origins.`,
  );
  await expect(page).toHaveURL(`${base}/admin/`);
});

import { type APIRequestContext, type Page, request as newRequest } from "@playwright/test";
import { ADMIN, BASE, PASSWORD, accountMenu, apiAs, expect, expectAccessible, newUser, ownInstall, signIn, test, uniqueTitle } from "./fixtures.ts";

// The Users screens (spec step 3). Each test makes the people it changes, and finds them by a
// search for its own tag, since every other spec adds users too.

const table = (page: Page) => page.getByRole("main").getByRole("table");
const bar = (page: Page) => page.getByRole("region", { name: "Bulk actions" });
const rowOf = (page: Page, name: string) => table(page).getByRole("row").filter({ has: page.getByRole("link", { name, exact: true }) });
const accountBox = (page: Page) => page.getByRole("main").getByRole("group", { name: "Account" });

/** The status a sign-in with these gets, from a client of its own, so no page's session changes. */
async function signInStatus(email: string, password: string) {
  const api = await newRequest.newContext({ baseURL: BASE, ignoreHTTPSErrors: true, extraHTTPHeaders: { origin: BASE } });
  const status = (await api.post("/api/auth/login", { data: { email, password } })).status();
  await api.dispose();
  return status;
}

/** Whether `secret` is anywhere the page keeps things: its markup, its inputs, its history entry
 * or its storage. Only true or false comes back, so a failure never prints the secret. */
async function leaks(page: Page, secret: string) {
  // page.content() is the document's markup, as outerHTML would give it.
  if ((await page.content()).includes(secret)) return true;
  return page.evaluate(
    (s) =>
      [
        JSON.stringify(history.state ?? null),
        JSON.stringify({ ...localStorage }),
        JSON.stringify({ ...sessionStorage }),
        ...[...document.querySelectorAll("input, textarea")].map((i) => (i as HTMLInputElement).value),
      ].some((v) => v.includes(s)),
    secret,
  );
}

/** An install of its own with its Admin, signed in on `page`; `api` is that Admin. Stop it after. */
async function fresh(page: Page, env?: Record<string, string>) {
  const own = await ownInstall({ env });
  const made = await page.request.post(`${own.base}/api/setup`, { data: { ...ADMIN, password: PASSWORD }, headers: { origin: own.base } });
  expect(made.status()).toBe(201);
  const api = await apiAs(ADMIN.email, PASSWORD, own.base);
  await signIn(page, { email: ADMIN.email }, own.base);
  return { base: own.base, api, stop: async () => (await api.dispose(), await own.stop()) };
}

/** A role of its own that manages people but may only touch its own content. */
async function managerRole(admin: APIRequestContext) {
  const role = `people_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 4)}`;
  const made = await admin.post("/api/admin/roles", { data: { slug: role, name: `People manager ${role}`, abilities: { content: "own", schemas: false, users: true } } });
  expect(made.status(), await made.text()).toBe(201);
  return role;
}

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

  test("the users list passes axe as a manager who isn't an Admin", async ({ page, admin }) => {
    // A role of its own that manages people, and someone holding it; the seed has none.
    const role = await managerRole(admin);
    const tag = uniqueTitle("Managed");
    const email = `${tag.toLowerCase().replace(/[^a-z0-9]+/g, "-")}-pm@e2e.test`;
    const pm = await admin.post("/api/users", { data: { name: `${tag} Pat`, email, password: PASSWORD, role } });
    expect(pm.status(), await pm.text()).toBe(201);
    const author = await newUser(admin, "author", `${tag} Ann`);
    const boss = await newUser(admin, "admin", `${tag} Ada`);

    await signIn(page, { email });
    await page.goto(`/admin/collections/users/?search=${encodeURIComponent(tag)}`);
    // An Admin is out of a manager's reach: View, no Delete and no checkbox; an Author is in it.
    const ada = rowOf(page, boss.name);
    await expect(ada.getByRole("link", { name: `View ${boss.name}`, exact: true })).toBeAttached();
    await expect(ada.getByRole("checkbox")).toHaveCount(0);
    await expect(rowOf(page, author.name).getByRole("checkbox", { name: `Select ${author.name}`, exact: true })).toBeVisible();
    await expectAccessible(page);
  });

  test("delete from the box with a linked post, then without, then the address works again", async ({ page, admin }) => {
    const gone = await newUser(admin, "author", uniqueTitle("Boxed"));
    const review = await admin.post("/api/reviews", { data: { title: uniqueTitle("Review"), author: gone.id } });
    expect(review.status(), await review.text()).toBe(201);
    const { id: reviewId } = (await review.json()) as { id: string };

    await signIn(page, "admin");
    await page.goto(`/admin/collections/users/${gone.id}/`);
    const opener = accountBox(page).getByRole("button", { name: "Delete user", exact: true });
    await opener.click();
    const dialog = page.getByRole("dialog", { name: `Delete ${gone.name}?` });
    await expect(dialog).toContainText(`${gone.email} is free again`);
    await expectAccessible(page);
    const confirm = dialog.getByRole("button", { name: `Delete ${gone.name}`, exact: true });
    await confirm.click();
    // Refused while the review links to them: the dialog stays, saying why.
    await expect(dialog).toContainText(`${gone.name} can't be deleted yet: 1 other document links to this one`);
    await expect(page).toHaveURL(new RegExp(`/admin/collections/users/${gone.id}/$`));

    const unlinked = await admin.patch(`/api/reviews/${reviewId}`, { data: { author: null } });
    expect(unlinked.status(), await unlinked.text()).toBe(200);
    await confirm.click();
    await expect(page).toHaveURL(/\/admin\/collections\/users\/$/);
    const main = page.getByRole("main");
    await expect(main.getByRole("status").filter({ hasText: `Deleted ${gone.name}.` })).toHaveCount(1);
    await expect(main.getByRole("button", { name: "Undo" })).toHaveCount(0);

    // S17: their login is wiped, and their address is free for a new account.
    expect(await signInStatus(gone.email, PASSWORD)).toBe(401);
    const again = `${PASSWORD}-anew`;
    const made = await admin.post("/api/users", { data: { name: gone.name, email: gone.email, password: again, role: "viewer" } });
    expect(made.status(), await made.text()).toBe(201);
    await (await apiAs(gone.email, again)).dispose();
    expect(await signInStatus(gone.email, PASSWORD)).toBe(401);
  });
});

test.describe("adding and changing users (D5, D6)", () => {
  // D24: Ann is added as an Author, signs in, becomes an Editor, then a Reviewer who only reads.
  test("the users test", async ({ page, newContext }) => {
    const name = uniqueTitle("Invited");
    const email = `${name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}@e2e.test`;
    await signIn(page, "admin");
    await page.goto("/admin/collections/users/");
    const main = page.getByRole("main");
    await main.getByRole("link", { name: "Add new user", exact: true }).click();
    await expect(main.getByRole("heading", { level: 1, name: "Add new user" })).toBeVisible();

    await main.getByRole("textbox", { name: "Name" }).fill(name);
    const box = main.getByRole("group", { name: "Account" });
    await box.getByRole("textbox", { name: /^Email/ }).fill(email);
    const role = box.getByRole("combobox", { name: "Role" });
    await expect(role).toHaveValue("viewer");
    await role.selectOption("author");
    const field = box.getByRole("textbox", { name: "Temporary password" });
    // T1: plain text, which the browser won't offer to save as the Admin's own login.
    await expect(field).toHaveAttribute("type", "text");
    await expect(field).toHaveAttribute("autocomplete", "off");
    // Read once and never printed: a failing match says only true or false.
    const password = await field.inputValue();
    expect(/^[2-9a-km-z]{4}(-[2-9a-km-z]{4}){3}$/.test(password)).toBe(true);
    await expectAccessible(page);

    const created = page.waitForResponse((r) => r.request().method() === "POST" && new URL(r.url()).pathname === "/api/users");
    await box.getByRole("button", { name: "Create user" }).click();
    expect((await created).status()).toBe(201);
    await expect(page).toHaveURL(/\/admin\/collections\/users\/[^/]+\/$/);
    await expect(main.locator(".banner.info")).toHaveText(`${name} can sign in now with ${email}.`);
    // Gone from the screen, and never put in the history entry or storage (C13).
    expect(await leaks(page, password)).toBe(false);

    // The new person signs in with what the Admin sent them.
    const theirs = await (await newContext()).newPage();
    await theirs.goto("/admin/sign-in/");
    const form = theirs.getByRole("main");
    await form.getByLabel("Email").fill(email);
    await form.getByLabel("Password", { exact: true }).fill(password);
    await form.getByRole("button", { name: "Sign in" }).click();
    await expect(theirs).toHaveURL(/\/admin\/$/);
    // An Author may not publish.
    await theirs.goto("/admin/collections/articles/new/");
    const publishBox = theirs.getByRole("main").getByRole("group", { name: "Publish" });
    await expect(publishBox.getByRole("button", { name: "Save draft" })).toBeVisible();
    await expect(publishBox.getByRole("button", { name: "Publish", exact: true })).toHaveCount(0);

    // The Admin makes them an Editor, with one Save.
    await expect(role).toHaveValue("author");
    await role.selectOption("editor");
    await expect(box).toContainText(`${name}'s next click uses the new role.`);
    const changed = page.waitForResponse((r) => r.request().method() === "PATCH" && new URL(r.url()).pathname.startsWith("/api/users/"));
    await box.getByRole("button", { name: "Save and change role" }).click();
    expect((await changed).status()).toBe(200);

    // D19: their tab's next focus hears it, says so, and offers Publish.
    await theirs.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
    await expect(theirs.getByText("Your role is now Editor. The admin shows what you can do now.")).toBeVisible();
    await expect(publishBox.getByRole("button", { name: "Publish", exact: true })).toBeVisible();

    // The Admin adds a role that only reads: nobody has it yet.
    const annUrl = page.url();
    const reviewer = uniqueTitle("Reviewer");
    await page.goto("/admin/settings/roles/");
    await main.getByRole("button", { name: "Add role" }).first().click();
    const add = page.getByRole("dialog", { name: "Add role" });
    await add.getByRole("textbox", { name: "Name" }).fill(reviewer);
    await expect(add.getByRole("radio", { name: "Read only" })).toBeChecked();
    await add.getByRole("button", { name: "Add role" }).click();
    await expect(add).toBeHidden();
    const custom = main.getByRole("table", { name: "Custom" });
    const reviewerRow = custom.getByRole("row").filter({ has: page.getByRole("rowheader", { name: reviewer, exact: true }) });
    await expect(reviewerRow.getByRole("link", { name: "0 people" })).toBeVisible();
    await expect(reviewerRow.getByRole("button", { name: `Delete ${reviewer}`, exact: true })).toBeVisible();

    // Ann moves to it; the count follows, and Delete gives way to why it can't be.
    await page.goto(annUrl);
    await role.selectOption({ label: reviewer });
    const moved = page.waitForResponse((r) => r.request().method() === "PATCH" && new URL(r.url()).pathname.startsWith("/api/users/"));
    await box.getByRole("button", { name: "Save and change role" }).click();
    expect((await moved).status()).toBe(200);
    await page.goto("/admin/settings/roles/");
    await expect(reviewerRow.getByRole("link", { name: "1 person" })).toBeVisible();
    await expect(reviewerRow).toContainText("1 person has this role. Give them another role first.");
    await expect(reviewerRow.getByRole("button", { name: `Delete ${reviewer}`, exact: true })).toHaveCount(0);

    // Ann can only read now: her list offers no Add new.
    await theirs.goto("/admin/collections/articles/");
    // The h1 is named from the schemas, set together with access (loadFor): named, access is known.
    await expect(theirs.getByRole("main").getByRole("heading", { level: 1, name: "Articles" })).toBeVisible();
    await expect(theirs.getByRole("main").getByRole("link", { name: /^Add new/ })).toHaveCount(0);
  });
});

test.describe("without the users ability (D2)", () => {
  test("an Editor sees no Users or Roles, the permission text at their URLs, and all of Your account", async ({ page }) => {
    await signIn(page, "editor");
    const nav = page.getByRole("navigation", { name: "Main" });
    await expect(nav.getByRole("link", { name: "Users", exact: true })).toHaveCount(0);
    await expect(nav.getByRole("link", { name: "Roles", exact: true })).toHaveCount(0);
    for (const [url, heading] of [
      ["/admin/collections/users/", "Users"],
      ["/admin/collections/users/new/", "Users"],
      ["/admin/settings/roles/", "Roles"],
    ] as const) {
      await page.goto(url);
      const main = page.getByRole("main");
      await expect(main.getByRole("heading", { level: 1, name: heading })).toBeVisible();
      await expect(main).toContainText("You don't have permission to manage users.");
      await expect(main.getByRole("table")).toHaveCount(0);
      await expect(main.getByRole("group", { name: "Account" })).toHaveCount(0);
    }
    await expectAccessible(page);

    // Their own account is theirs, every tab of it.
    await page.goto("/admin/account/");
    const tabs = page.getByRole("main").getByRole("navigation", { name: "Your account" });
    for (const name of ["Profile", "Password and sessions", "API keys"]) {
      await tabs.getByRole("link", { name, exact: true }).click();
      await expect(tabs.getByRole("link", { name, exact: true })).toHaveAttribute("aria-current", "page");
      await expect(page.getByRole("main")).not.toContainText("You don't have permission");
    }
  });
});

test.describe("the last Admin (D9)", () => {
  test("its role select is disabled with why and it has no Delete; two Admins can become one", async ({ page }) => {
    // Its own install: the shared one has many Admins.
    const own = await fresh(page);
    try {
      const bea = await newUser(own.api, "admin", "Bea Admin");
      const roles = (url: URL) => url.pathname === "/api/admin/roles";
      // A count out of date (another tab demoted someone since): one Admin, by the list.
      await page.route(roles, async (route) => {
        const res = await route.fetch();
        const body = (await res.json()) as { docs: { slug: string; holders?: number }[] };
        await route.fulfill({ response: res, json: { ...body, docs: body.docs.map((r) => (r.slug === "admin" ? { ...r, holders: 1 } : r)) } });
      });
      await page.goto(`${own.base}/admin/collections/users/${bea.id}/`);
      const box = accountBox(page);
      const role = box.getByRole("combobox", { name: "Role" });
      await expect(role).toBeDisabled();
      await expect(role).toHaveAccessibleDescription(/Bea Admin is the only Admin\. Make someone else an Admin first\./);
      await expect(box.getByRole("button", { name: "Delete user" })).toHaveCount(0);
      await expectAccessible(page);

      // The real count: two Admins, so Bea can stop being one, after the confirm.
      await page.unroute(roles);
      await page.reload();
      await expect(role).toBeEnabled();
      await expect(box.getByRole("button", { name: "Delete user" })).toBeVisible();
      await expectAccessible(page);
      await role.selectOption("editor");
      await box.getByRole("button", { name: "Save and change role" }).click();
      const confirm = page.getByRole("dialog", { name: "Take Admin away from Bea Admin?" });
      await expect(confirm).toContainText("They can no longer manage people or content types.");
      await expectAccessible(page);
      const changed = page.waitForResponse((r) => r.request().method() === "PATCH" && new URL(r.url()).pathname === `/api/users/${bea.id}`);
      await confirm.getByRole("button", { name: "Change role" }).click();
      expect((await changed).status()).toBe(200);

      // Now the one left is the last Admin: their account says so, and the server holds it.
      await page.goto(`${own.base}/admin/account/`);
      await expect(page.getByRole("main")).toContainText("You're the only Admin. Make someone else an Admin before you can stop being one.");
      const me = (await (await own.api.get("/api/auth/me")).json()) as { id: string };
      const refused = await own.api.patch(`/api/users/${me.id}`, { data: { role: "editor" } });
      expect(refused.status()).toBe(409);
      expect(await refused.text()).toContain("This is the last Admin.");
    } finally {
      await own.stop();
    }
  });
});

test.describe("reach (D9)", () => {
  test("a manager sees an Admin's account read-only, and the server refuses a forced change", async ({ page, admin }) => {
    const role = await managerRole(admin);
    const tag = uniqueTitle("Reach");
    const email = `${tag.toLowerCase().replace(/[^a-z0-9]+/g, "-")}-pm@e2e.test`;
    const pm = await admin.post("/api/users", { data: { name: `${tag} Pat`, email, password: PASSWORD, role } });
    expect(pm.status(), await pm.text()).toBe(201);
    const boss = await newUser(admin, "admin", `${tag} Ada`);

    await signIn(page, { email });
    await page.goto(`/admin/collections/users/${boss.id}/`);
    const box = accountBox(page);
    await expect(box).toContainText(`Email: ${boss.email}`);
    await expect(box).toContainText("Only an Admin can change this account.");
    await expect(box.getByRole("combobox")).toHaveCount(0);
    await expect(box.getByRole("textbox")).toHaveCount(0);
    await expect(box.getByRole("button", { name: "Delete user" })).toHaveCount(0);
    await expectAccessible(page);

    // What the screen doesn't offer, the server refuses anyway.
    const theirs = await apiAs(email);
    try {
      expect((await theirs.patch(`/api/users/${boss.id}`, { data: { email: `moved-${boss.email}` } })).status()).toBe(403);
      expect((await theirs.delete(`/api/users/${boss.id}`)).status()).toBe(403);
    } finally {
      await theirs.dispose();
    }
    const still = (await (await admin.get(`/api/users/${boss.id}`)).json()) as { email: string };
    expect(still.email).toBe(boss.email);
  });
});

test.describe("names and secrets", () => {
  test("a markup-like name is text everywhere a user is named", async ({ page }) => {
    const alerts: string[] = [];
    page.on("dialog", (d) => {
      alerts.push(d.type());
      void d.dismiss();
    });
    const tag = uniqueTitle("Markup");
    const name = `<img src=x onerror=alert(1)> ${tag}`;
    const email = `${tag.toLowerCase().replace(/[^a-z0-9]+/g, "-")}@e2e.test`;
    const noImage = async () => expect(page.locator('img[src="x"]')).toHaveCount(0);

    await signIn(page, "admin");
    await page.goto("/admin/collections/users/new/");
    const main = page.getByRole("main");
    await main.getByRole("textbox", { name: "Name" }).fill(name);
    await accountBox(page).getByRole("textbox", { name: /^Email/ }).fill(email);
    await accountBox(page).getByRole("button", { name: "Create user" }).click();
    // The invited banner, the heading and the box.
    await expect(main.locator(".banner.info")).toHaveText(`${name} can sign in now with ${email}.`);
    await expect(main.getByRole("heading", { level: 1 })).toHaveText(name);
    await noImage();
    await accountBox(page).getByRole("button", { name: "Delete user" }).click();
    const fromBox = page.getByRole("dialog", { name: `Delete ${name}?` });
    await expect(fromBox.getByRole("button", { name: `Delete ${name}`, exact: true })).toBeVisible();
    await noImage();
    await fromBox.getByRole("button", { name: "Cancel" }).click();
    await page.setViewportSize({ width: 320, height: 800 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);

    // The list and its own delete dialog.
    await page.goto(`/admin/collections/users/?search=${encodeURIComponent(tag)}`);
    await expect(rowOf(page, name)).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth)).toBe(true);
    await page.setViewportSize({ width: 1280, height: 800 });
    const row = rowOf(page, name);
    await row.hover();
    await row.getByRole("button", { name: `Delete ${name}`, exact: true }).click();
    await expect(page.getByRole("dialog", { name: `Delete ${name}?` })).toBeVisible();
    await noImage();
    expect(alerts).toEqual([]);
  });

  test("an Admin's new password for someone ends their share links, and leaves no trace", async ({ page, newContext }) => {
    // Its own install: share links need a site to point at, which the shared one has none of.
    const own = await fresh(page, { TACHYON_LIVE_PREVIEW__SITE_URL: "https://site.example" });
    try {
      const notes = await own.api.post("/api/admin/collections", { data: { slug: "notes", labels: { singular: "Note", plural: "Notes" }, versions: { drafts: true }, fields: [{ name: "title", type: "text" }] } });
      expect(notes.status(), await notes.text()).toBe(201);
      // Sharing takes the right to publish (share_right), which an Author hasn't: an Editor has it.
      const ann = await newUser(own.api, "editor", "Ann Editor");
      const theirs = await apiAs(ann.email, PASSWORD, own.base);
      const note = await theirs.post("/api/notes", { data: { title: "Hers" } });
      expect(note.status(), await note.text()).toBe(201);
      const { id } = (await note.json()) as { id: string };
      const shared = await theirs.post(`/api/notes/${id}/share`, { data: {} });
      expect(shared.status()).toBe(201);
      const { token } = (await shared.json()) as { token: string };
      const keyMade = await theirs.post("/api/auth/keys", { data: { name: "Script", scopes: ["notes:read"] } });
      expect(keyMade.status()).toBe(201);
      const { key } = (await keyMade.json()) as { key: string };
      await theirs.dispose();
      /** What their API key gets, from a client with no cookie, so only the key says who's asking. */
      const viaKey = async () => {
        const script = await newRequest.newContext({ baseURL: own.base, ignoreHTTPSErrors: true });
        const status = (await script.get("/api/notes?limit=1", { headers: { authorization: `Bearer ${key}` } })).status();
        await script.dispose();
        return status;
      };
      expect(await viaKey()).toBe(200);
      // Their own tab, open while the Admin works.
      const tab = await (await newContext()).newPage();
      await signIn(tab, { email: ann.email }, own.base);
      /** What a share link's reader gets: the token as its credential, from a client of its own. */
      const viaShare = async () => {
        const reader = await newRequest.newContext({ baseURL: own.base, ignoreHTTPSErrors: true });
        const status = (await reader.get(`/api/notes/${id}?draft=true`, { headers: { authorization: `Bearer ${token}`, "tachyon-share": "1" } })).status();
        await reader.dispose();
        return status;
      };
      expect(await viaShare()).toBe(200);

      await page.goto(`${own.base}/admin/collections/users/${ann.id}/`);
      const box = accountBox(page);
      // Their email changed, not yet saved: the note says what it ends, and axe passes. Put back.
      const email = box.getByRole("textbox", { name: "Email" });
      await email.fill(`moved-${ann.email}`);
      await expect(box).toContainText("When you save, Ann Editor is signed out everywhere");
      await expectAccessible(page);
      await email.fill(ann.email);
      await box.getByRole("button", { name: "Set a new password" }).click();
      const field = box.getByRole("textbox", { name: "Temporary password" });
      await expect(box).toContainText("every preview and share link they made ends");
      const password = await field.inputValue();
      await expectAccessible(page);
      const saved = page.waitForResponse((r) => r.request().method() === "PATCH" && new URL(r.url()).pathname === `/api/users/${ann.id}`);
      await box.getByRole("button", { name: "Save and set password" }).click();
      expect((await saved).status()).toBe(200);
      await expect(field).toHaveCount(0);
      expect(await leaks(page, password)).toBe(false);
      // C3: the link is gone with the old password. The API refuses its token as unknown (401);
      // the site's own page for the link, which isn't this server, is what answers 404.
      expect(await viaShare()).toBe(401);
      // C3: and so is their key, and their open tab finds itself signed out on its next step.
      expect(await viaKey()).toBe(401);
      await accountMenu(tab).click();
      await tab.getByRole("link", { name: "Your account" }).click();
      await expect(tab.getByRole("dialog", { name: "Your session has expired" })).toBeVisible();

      // Deleting them leaves nothing of it behind either.
      await box.getByRole("button", { name: "Delete user" }).click();
      const dialog = page.getByRole("dialog", { name: "Delete Ann Editor?" });
      await expect(dialog).toBeVisible();
      await expectAccessible(page);
      await dialog.getByRole("button", { name: "Delete Ann Editor", exact: true }).click();
      await expect(page).toHaveURL(/\/admin\/collections\/users\/$/);
      expect(await leaks(page, password)).toBe(false);
    } finally {
      await own.stop();
    }
  });
});

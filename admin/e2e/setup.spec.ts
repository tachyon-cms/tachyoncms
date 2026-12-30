import { ADMIN, BASE, PASSWORD, accountMenu, apiAs, createAccount, expect, expectAccessible, ownInstall, sharedSetupToken, signIn, signOut, test } from "./fixtures.ts";
import { png } from "./media.ts";


// The `setup` project runs this first, on the shared server, and its Admin is the one every
// other test signs in with. Any other project gets an empty install of its own.
test("an empty install opens on setup, and setup signs you in", { tag: "@cross" }, async ({ page, newContext }, info) => {
  const own = info.project.name === "setup" ? undefined : await ownInstall();
  const base = own?.base ?? BASE;
  try {
    await page.goto(`${base}/admin/`);
    await expect(page).toHaveURL(`${base}/admin/setup/`);
    await expect(page.getByRole("heading", { name: "Your account" })).toBeVisible();
    // Opened without the link, it asks for the token, and a wrong one is refused at its field.
    const token = page.getByLabel("Setup token");
    await expect(token).toHaveAccessibleDescription("It's in the server log, in the line that starts with setup needed.");
    await expectAccessible(page);
    await createAccount(page, "not the token");
    await expect(token).toBeFocused();
    await expect(token).toHaveAttribute("aria-invalid", "true");
    await expect(token).toHaveAccessibleDescription("It's in the server log, in the line that starts with setup needed.");
    await expectAccessible(page);
    await createAccount(page, own?.setupToken ?? sharedSetupToken());

    // Step 2: the install has nothing of its own yet. The shared one gets schema.json next.
    await expect(page.getByRole("heading", { name: "Start with" })).toBeFocused();
    await expect(page.getByRole("radio", { name: /^Blog/ })).toBeChecked();
    for (const name of ["Business", "Docs", "Nothing"]) await expect(page.getByRole("radio", { name: new RegExp(`^${name}`) })).not.toBeChecked();
    await expectAccessible(page);
    await page.getByRole("radio", { name: /^Nothing/ }).check();
    await page.getByRole("button", { name: "Finish setup" }).click();
    await expect(page).toHaveURL(`${base}/admin/`);
    await expect(accountMenu(page)).toBeVisible();
    await expect(page.getByRole("link", { name: "start from a template" })).toHaveAttribute("href", "/admin/content-types/?template");

    // Done once: from now on setup sends a newcomer to sign in.
    const other = await (await newContext()).newPage();
    await other.goto(`${base}/admin/setup/`);
    await expect(other).toHaveURL(`${base}/admin/sign-in/`);
  } finally {
    await own?.stop();
  }
});

// The WordPress test (D23): someone who has only used WordPress sets up a fresh install and
// publishes a post with a heading, links and an image. On an install of its own every time:
// the shared one gets schema.json, whose `pages` the starter would collide with.
test("the WordPress test: setup, the Blog starter, an image, a post with links, published", { tag: "@cross" }, async ({ page }) => {
  test.setTimeout(120_000);
  const own = await ownInstall();
  const base = own.base;
  const sidebar = page.getByRole("navigation", { name: "Main" });
  let api: Awaited<ReturnType<typeof apiAs>> | undefined;
  try {
    // From the link the server logs: the token leaves the address at once, and isn't asked for.
    await page.goto(own.setupLink);
    await expect(page).toHaveURL(`${base}/admin/setup/`);
    await expect(page.getByRole("heading", { name: "Your account" })).toBeVisible();
    await expect(page.getByLabel("Setup token")).toHaveCount(0);
    await createAccount(page);
    await expect(page.getByRole("heading", { name: "Start with" })).toBeFocused();
    const stored = await page.evaluate(() => JSON.stringify([{ ...localStorage }, { ...sessionStorage }, history.state]));
    expect(stored.includes(own.setupToken), "the setup token was stored").toBe(false);
    // The Finish button goes away as the starter starts: focus must move to its progress, never
    // fall back to the page, at any point while it runs.
    await page.evaluate(() => {
      const w = window as unknown as { onBody: number };
      w.onBody = 0;
      const check = () => void (document.activeElement === document.body && w.onBody++);
      new MutationObserver(check).observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true });
    });
    // By keyboard: a click on macOS WebKit leaves focus on the page before the app can move it.
    await page.getByRole("button", { name: "Finish setup" }).focus();
    await page.keyboard.press("Enter");
    const progress = page.getByRole("list", { name: "Blog starter progress" });
    await expect(progress).toBeFocused();
    await expect(page.getByRole("status").filter({ hasText: "Your blog is ready to write in." })).toBeAttached();
    await expect(page.locator("p.done")).toHaveText("Your blog is ready to write in.");
    expect(await page.evaluate(() => (window as unknown as { onBody: number }).onBody)).toBe(0);
    await expect(progress).toBeFocused();
    for (const label of ["Media", "Categories", "Pages", "Posts", "Site"])
      await expect(progress.getByRole("listitem").filter({ hasText: label })).toContainText("Added");
    await expectAccessible(page);
    await page.getByRole("button", { name: "Go to the dashboard" }).click();
    await expect(page).toHaveURL(`${base}/admin/`);
    for (const label of ["Posts", "Pages", "Media", "Categories", "Site"])
      await expect(sidebar.getByRole("link", { name: label, exact: true })).toBeVisible();

    // An image, with the alt text the starter makes required.
    await sidebar.getByRole("link", { name: "Media", exact: true }).click();
    await page.locator('input[type="file"]').setInputFiles([png("sunrise.png")]);
    const details = page.getByRole("region", { name: "Details for 1 file" });
    // The starter makes alt text required: without it the upload is refused.
    await details.getByRole("button", { name: "Upload 1 file" }).click();
    await expect(details.getByText("Alt text is required")).toBeVisible();
    api = await apiAs(ADMIN.email, PASSWORD, base);
    const bare = await api.post("/api/media", { multipart: { file: png("bare.png") } });
    expect(bare.status(), await bare.text()).toBe(422);
    expect(((await bare.json()) as { errors: { path: string }[] }).errors.map((e) => e.path)).toEqual(["alt"]);
    await details.getByLabel(/Alt text/).fill("The sun over the hills");
    await details.getByRole("button", { name: "Upload 1 file" }).click();
    await expect(page.getByRole("link", { name: /sunrise/ }).getByRole("img", { name: "The sun over the hills" })).toBeVisible();

    // A page to link to.
    await page.goto(`${base}/admin/collections/pages/new/`);
    await page.getByLabel("Title").fill("About us");
    await page.getByRole("group", { name: "Publish", exact: true }).getByRole("button", { name: "Publish", exact: true }).click();
    await expect(page).toHaveURL(/\/admin\/collections\/pages\/[0-9a-f-]{36}\/$/);

    // The post: a heading, a link out, a link to the page, and the image.
    await sidebar.getByRole("link", { name: "Posts", exact: true }).click();
    await page.getByRole("link", { name: "Add new", exact: true }).first().click();
    await page.getByLabel("Title").fill("Hello world");
    const content = page.getByRole("textbox", { name: "Content", exact: true });
    const bar = page.getByRole("toolbar", { name: "Content formatting" });
    await content.click();
    await page.keyboard.type("Welcome");
    await bar.getByRole("combobox", { name: "Text style" }).selectOption({ label: "Heading 2" });
    await content.getByText("Welcome").click();
    await page.keyboard.press("End");
    await page.keyboard.press("Enter");
    // The words go in first; each link's are then picked with Shift and the arrows, from the
    // end, so nothing is typed next to a link.
    await page.keyboard.type("Read elsewhere, or about us.");
    const pick = async (words: string, skip: number) => {
      for (let i = 0; i < skip; i++) await page.keyboard.press("ArrowLeft");
      for (let i = 0; i < words.length; i++) await page.keyboard.press("Shift+ArrowLeft");
    };
    await pick("about us", 1);
    await bar.getByRole("button", { name: "Link", exact: true }).click();
    const link = page.getByRole("dialog", { name: "Link" });
    await link.getByRole("tab", { name: "Link to a document" }).click();
    await expect(link.getByRole("combobox", { name: "Search in" })).toHaveValue("pages");
    const box = link.getByRole("combobox", { name: "Document" });
    await box.click();
    await box.pressSequentially("About");
    await link.getByRole("option", { name: "About us" }).click();
    await link.getByRole("button", { name: "Add link" }).click();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    // A link to a document has no web address, so it's an `a` without `href`, not a link role.
    await expect(content.locator("a", { hasText: "about us" })).toBeVisible();

    // From the line's start, so no arrow crosses a link's edge (which takes a press of its own).
    await content.locator("p", { hasText: "Read" }).click({ position: { x: 1, y: 8 } });
    for (let i = 0; i < "Read ".length; i++) await page.keyboard.press("ArrowRight");
    for (let i = 0; i < "elsewhere".length; i++) await page.keyboard.press("Shift+ArrowRight");
    await bar.getByRole("button", { name: "Link", exact: true }).click();
    await link.getByRole("textbox", { name: "Web address" }).fill("https://example.com/");
    await link.getByRole("button", { name: "Add link" }).click();
    await expect(content.getByRole("link", { name: "elsewhere" })).toBeVisible();

    await content.locator("p", { hasText: "Read" }).click();
    await page.keyboard.press(process.platform === "darwin" ? "Meta+ArrowRight" : "End");
    await bar.getByRole("button", { name: "Insert", exact: true }).click();
    await bar.getByRole("button", { name: "File from Media" }).click();
    await page.getByRole("dialog").getByRole("button", { name: /sunrise/ }).click();
    await expect(content.getByRole("link", { name: "sunrise.png" })).toBeVisible();
    await expectAccessible(page);

    const publish = page.getByRole("group", { name: "Publish", exact: true });
    await publish.getByRole("button", { name: "Publish", exact: true }).click();
    await expect(publish.locator("p").filter({ hasText: /^Status:/ })).toHaveText("Status: Published");
    // What was published is what was written: the heading, both links and the image.
    const id = /posts\/([0-9a-f-]{36})\//.exec(page.url())![1];
    const post = (await (await api.get(`/api/posts/${id}?depth=0`)).json()) as { status: string; content: unknown };
    const page_ = (await (await api.get("/api/pages?depth=0")).json()) as { docs: { id: string }[] };
    const file = (await (await api.get("/api/media?depth=0")).json()) as { docs: { id: string }[] };
    expect(post.status).toBe("published");
    const text = (text: string, marks?: unknown[]) => ({ type: "text", text, ...(marks && { marks }) });
    expect(post.content).toEqual({
      type: "doc",
      content: [
        { type: "heading", attrs: { level: 2 }, content: [text("Welcome")] },
        {
          type: "paragraph",
          content: [
            text("Read "),
            text("elsewhere", [{ type: "link", attrs: { href: "https://example.com/" } }]),
            text(", or "),
            text("about us", [{ type: "link", attrs: { doc: { relationTo: "pages", value: page_.docs[0].id } } }]),
            text("."),
          ],
        },
        { type: "upload", attrs: { relationTo: "media", value: file.docs[0].id } },
      ],
    });

    await sidebar.getByRole("link", { name: "Posts", exact: true }).click();
    await expect(page.getByRole("row").filter({ hasText: "Hello world" })).toContainText("Published");

    await signOut(page);
    await expect(page).toHaveURL(`${base}/admin/sign-in/`);
    await signIn(page, { email: ADMIN.email }, base);
    await expect(accountMenu(page)).toBeVisible();
    await sidebar.getByRole("link", { name: "Posts", exact: true }).click();
    await expect(page.getByRole("row").filter({ hasText: "Hello world" })).toContainText("Published");
  } finally {
    await api?.dispose();
    await own.stop();
  }
});


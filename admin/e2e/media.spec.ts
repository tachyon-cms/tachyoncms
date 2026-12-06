import { createServer, type Server } from "node:http";
import { deflateSync } from "node:zlib";
import type { APIRequestContext, Page } from "@playwright/test";
import { PASSWORD, apiAs, expect, expectAccessible, newUser, shiftTab, signIn, tab, test } from "./fixtures.ts";

const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
  "base64",
);
/** A `w` × `h` PNG of one colour: small to send, slow to make sizes from. */
function bigPng(w: number, h: number): Buffer {
  const crc = (buf: Buffer) => {
    let c = ~0;
    for (const b of buf) {
      c ^= b;
      for (let k = 0; k < 8; k++) c = c & 1 ? (c >>> 1) ^ 0xedb88320 : c >>> 1;
    }
    return ~c >>> 0;
  };
  const chunk = (type: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const out = Buffer.alloc(body.length + 8);
    out.writeUInt32BE(data.length, 0);
    body.copy(out, 4);
    out.writeUInt32BE(crc(body), body.length + 4);
    return out;
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(w, 0);
  head.writeUInt32BE(h, 4);
  head.set([8, 2], 8);
  const rows = Buffer.alloc((w * 3 + 1) * h, 0x80);
  for (let y = 0; y < h; y++) rows[y * (w * 3 + 1)] = 0;
  return Buffer.concat([Buffer.from("\x89PNG\r\n\x1a\n", "binary"), chunk("IHDR", head), chunk("IDAT", deflateSync(rows)), chunk("IEND", Buffer.alloc(0))]);
}
const png = (name: string) => ({ name, mimeType: "image/png", buffer: PNG });
const pdf = (name: string) => ({ name, mimeType: "application/pdf", buffer: Buffer.from("%PDF-1.4\n%%EOF\n") });

/** An upload collection of its own, out of the sidebar, so no other test sees it. Images and
 * PDFs, a thumbnail size, and whatever `upload` and `extra` add. Returns its slug. */
async function pics(admin: APIRequestContext, upload: Record<string, unknown> = {}, extra: Record<string, unknown> = {}) {
  const slug = `pics_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
  const res = await admin.post("/api/admin/collections", {
    data: {
      slug,
      labels: { singular: "Picture", plural: "Pictures" },
      admin: { hidden: true },
      upload: {
        mimeTypes: ["image/*", "application/pdf"],
        imageSizes: [{ name: "thumbnail", width: 300, height: 300 }],
        adminThumbnail: "thumbnail",
        ...upload,
      },
      fields: [{ name: "alt", type: "text" }],
      ...extra,
    },
  });
  expect(res.status(), await res.text()).toBe(201);
  return slug;
}

/** `admin.post`, sent again while the server answers that the fields just changed: other
 * workers adding collections change the folders' schema under this test. */
async function post(admin: APIRequestContext, url: string, data: Record<string, unknown>) {
  for (let i = 0; ; i++) {
    const res = await admin.post(url, { data });
    if (res.status() !== 409 || i === 100 || !(await res.text()).includes("fields just changed")) return res;
    await new Promise((r) => setTimeout(r, 50));
  }
}

const docs = async (admin: APIRequestContext, slug: string) =>
  ((await (await admin.get(`/api/${slug}?limit=100&depth=0`)).json()) as { docs: Record<string, unknown>[] }).docs;

const grid = (page: Page) => page.getByRole("list", { name: "Pictures" });
const tile = (page: Page, name: string | RegExp) => grid(page).getByRole("link", { name });
const uploads = (page: Page) => page.getByRole("list", { name: "Uploads" });
const chooser = (page: Page) => page.locator('input[type="file"]');

/** A server on 127.0.0.1 that hands out the PNG, for "Add from URL". Never the internet. */
async function fixtureServer(): Promise<{ server: Server; url: string; port: number }> {
  const server = createServer((req, res) => {
    res.writeHead(200, { "content-type": "image/png", "content-length": PNG.length });
    res.end(PNG);
  });
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  const { port } = server.address() as { port: number };
  return { server, url: `http://127.0.0.1:${port}`, port };
}

test.describe("the media library", () => {
  test("single, bulk and from-URL uploads show thumbnails at once", { tag: "@cross" }, async ({ page, admin }) => {
    const fixture = await fixtureServer();
    try {
      const slug = await pics(admin, {
        bulkUpload: true,
        // The fixture is on a private address, which the safe fetch refuses unless told.
        skipSafeFetch: [{ protocol: "http", hostname: "127.0.0.1", port: String(fixture.port) }],
      });
      await signIn(page, "editor");
      await page.goto(`/admin/collections/${slug}/`);
      await expect(page.getByRole("heading", { name: "Pictures", level: 1 })).toBeVisible();
      await expect(page.getByText("No pictures yet")).toBeVisible();
      await expectAccessible(page);

      await chooser(page).setInputFiles([png("one.png")]);
      await expect(uploads(page).getByText("one.png uploaded")).toBeVisible();
      await expect(tile(page, /one\.png/).locator("img")).toHaveAttribute("src", /one/);
      await expect(page.getByRole("status").filter({ hasText: "1 uploaded." })).toBeAttached();

      await chooser(page).setInputFiles([png("two.png"), png("three.png"), pdf("menu.pdf")]);
      await expect(page.getByText("3 uploaded.")).toBeVisible();
      for (const name of ["two.png", "three.png"]) await expect(tile(page, new RegExp(name)).locator("img")).toBeVisible();
      // A file that isn't an image shows its type instead.
      await expect(tile(page, /menu\.pdf/).getByText("PDF", { exact: true })).toBeVisible();
      await expectAccessible(page);

      await page.getByRole("button", { name: "Add from URL" }).click();
      const dialog = page.getByRole("dialog", { name: "Add from URL" });
      await expect(dialog).toBeVisible();
      await expectAccessible(page);
      await dialog.getByLabel("URL").fill(`${fixture.url}/remote.png`);
      await dialog.getByRole("button", { name: "Add" }).click();
      await expect(dialog).toBeHidden();
      await expect(tile(page, /remote\.png/).locator("img")).toBeVisible();
      expect((await docs(admin, slug)).map((d) => d.filename).sort()).toEqual(["menu.pdf", "one.png", "remote.png", "three.png", "two.png"]);
    } finally {
      fixture.server.close();
    }
  });

  test("a URL the server won't fetch is refused with its reason, in the dialog", async ({ page, admin }) => {
    const fixture = await fixtureServer();
    try {
      const slug = await pics(admin);
      await signIn(page, "editor");
      await page.goto(`/admin/collections/${slug}/`);
      await page.getByRole("button", { name: "Add from URL" }).click();
      const dialog = page.getByRole("dialog", { name: "Add from URL" });
      await dialog.getByLabel("URL").fill(`${fixture.url}/inside.png`);
      await dialog.getByRole("button", { name: "Add" }).click();
      await expect(dialog.getByText("this URL points at a private address")).toBeVisible();
      await expect(dialog.getByLabel("URL")).toHaveAttribute("aria-invalid", "true");
      await expectAccessible(page);
      await dialog.getByRole("button", { name: "Cancel" }).click();
      await expect(dialog).toBeHidden();
      expect(await docs(admin, slug)).toEqual([]);
    } finally {
      fixture.server.close();
    }
  });

  test("no Add from URL where the collection takes none", async ({ page, admin }) => {
    const slug = await pics(admin, { pasteURL: false });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await expect(chooser(page)).toBeVisible();
    await expect(page.getByRole("button", { name: "Add from URL" })).toHaveCount(0);
  });

  test("the drop zone works by keyboard", async ({ page, admin }) => {
    const slug = await pics(admin);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await page.getByRole("button", { name: "Add from URL" }).focus();
    // The stop before it is the real file input behind the zone; Enter opens the picker.
    await shiftTab(page);
    await expect(chooser(page)).toBeFocused();
    const picked = page.waitForEvent("filechooser");
    await page.keyboard.press("Enter");
    const fc = await picked;
    expect(fc.isMultiple()).toBe(false);
    await fc.setFiles([png("keyed.png")]);
    await expect(tile(page, /keyed\.png/)).toBeVisible();
    // The Upload button by the heading opens the same picker.
    const again = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Upload", exact: true }).click();
    await (await again).setFiles([]);
  });

  test("too big, wrong type and one at a time are refused per file, before sending", async ({ page, admin }) => {
    const slug = await pics(admin, { bulkUpload: true, filesizeLimit: 100, mimeTypes: ["image/*"] });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await expect(page.getByText("Images, up to 100 bytes each.")).toBeVisible();
    const sent: string[] = [];
    page.on("request", (r) => r.method() === "POST" && r.url().includes(`/api/${slug}`) && sent.push(r.url()));
    await chooser(page).setInputFiles([
      png("fine.png"),
      { name: "huge.png", mimeType: "image/png", buffer: Buffer.alloc(500, 1) },
      pdf("menu.pdf"),
    ]);
    await expect(page.getByText("1 uploaded, 2 refused.")).toBeVisible();
    await expect(uploads(page).getByText("huge.png is 500 bytes; files here can be up to 100 bytes.")).toBeVisible();
    await expect(uploads(page).getByText("menu.pdf is application/pdf; this collection takes image/*.")).toBeVisible();
    expect(sent).toHaveLength(1);
    await expectAccessible(page);
  });

  test("what the server refuses shows its reason on that file", async ({ page, admin }) => {
    const slug = await pics(admin, { bulkUpload: true, filesizeLimit: 100 });
    // The page is told of no limit, so only the server's own check stands.
    await page.route("**/api/admin/collections", async (route) => {
      const res = await route.fetch();
      const body = (await res.json()) as { docs: { schema: { slug: string; upload?: Record<string, unknown> } }[] };
      for (const d of body.docs) if (d.schema.slug === slug) d.schema.upload!.filesizeLimit = null;
      await route.fulfill({ response: res, json: body });
    });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await chooser(page).setInputFiles([
      { name: "huge.png", mimeType: "image/png", buffer: Buffer.alloc(500, 1) },
      // Named as an image, but its bytes are text: the server reads the bytes.
      { name: "fake.png", mimeType: "image/png", buffer: Buffer.from("just some words") },
    ]);
    await expect(page.getByText("0 uploaded, 2 refused.")).toBeVisible();
    await expect(uploads(page).getByText("the file is over this collection's limit of 100 bytes")).toBeVisible();
    await expect(uploads(page).getByText(/this file is text\/plain; this collection takes image\/\*, application\/pdf/)).toBeVisible();
    expect(await docs(admin, slug)).toEqual([]);
  });

  test("cancel aborts", async ({ page, admin }) => {
    const slug = await pics(admin);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    // Held at the network, so the upload is still in flight when Cancel is pressed.
    let held: (() => void) | undefined;
    await page.route(`**/api/${slug}?wait=true`, (route) => {
      held = () => void route.abort().catch(() => {});
    });
    await chooser(page).setInputFiles([png("slow.png")]);
    const item = uploads(page).getByRole("listitem").filter({ hasText: "slow.png" });
    await expect(item.getByRole("progressbar", { name: "Uploading slow.png" })).toBeVisible();
    await expectAccessible(page);
    await item.getByRole("button", { name: "Cancel upload of slow.png" }).click();
    await expect(item.getByText("slow.png cancelled")).toBeVisible();
    await expect(page.getByText("0 uploaded, 1 cancelled.")).toBeVisible();
    held?.();
    expect(await docs(admin, slug)).toEqual([]);
  });

  test("required alt asked before upload", async ({ page, admin }) => {
    const slug = await pics(
      admin,
      { bulkUpload: true },
      { fields: [{ name: "alt", type: "text", required: true }, { name: "caption", type: "text" }] },
    );
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await chooser(page).setInputFiles([png("cat.png"), png("dog.png")]);
    const form = page.getByRole("region", { name: "Details for 2 files" });
    await expect(form).toBeVisible();
    // Focus goes to the form, so a keyboard or screen reader user lands on it.
    await expect(form.getByRole("heading", { name: "Details for 2 files" })).toBeFocused();
    // Only what's required and has no default is asked.
    await expect(form.getByLabel(/Caption/)).toHaveCount(0);
    await expectAccessible(page);
    await form.getByRole("group", { name: "cat.png" }).getByLabel(/Alt/).fill("A cat asleep");
    await form.getByRole("button", { name: "Upload 2 files" }).click();
    await expect(form.getByRole("group", { name: "dog.png" }).getByText("Alt is required")).toBeVisible();
    await expect(form.getByRole("group", { name: "dog.png" }).getByLabel(/Alt/)).toBeFocused();
    await form.getByRole("group", { name: "dog.png" }).getByLabel(/Alt/).fill("A dog running");
    await form.getByRole("button", { name: "Upload 2 files" }).click();
    await expect(page.getByText("2 uploaded.")).toBeVisible();
    await expect(form).toBeHidden();
    // Back where the files were chosen.
    await expect(chooser(page)).toBeFocused();
    // The alt text is the thumbnail's.
    await expect(tile(page, /cat\.png/).getByRole("img", { name: "A cat asleep" })).toBeVisible();
    const alts = (await docs(admin, slug)).map((d) => d.alt).sort();
    expect(alts).toEqual(["A cat asleep", "A dog running"]);
  });

  test("processing sizes show, then the thumbnail arrives", async ({ page, admin }) => {
    const slug = await pics(admin);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await expect(page.getByText("No pictures yet")).toBeVisible();
    // The first two reads that hold the file answer as if its size job hadn't run yet.
    let early = 2;
    await page.route(new RegExp(`/api/${slug}(\\?|$)`), async (route) => {
      // Passed on untouched: WebKit's route.fetch() mangles a multipart body.
      if (route.request().method() !== "GET") return route.continue();
      const res = await route.fetch();
      const body = (await res.json()) as { docs: Record<string, unknown>[] };
      const fresh = body.docs.filter((d) => d.filename === "fresh.png");
      if (fresh.length && early-- > 0) for (const d of fresh) Object.assign(d, { sizes: { thumbnail: null }, thumbnailURL: null });
      await route.fulfill({ response: res, json: body });
    });
    await chooser(page).setInputFiles([png("fresh.png")]);
    await expect(tile(page, /fresh\.png/).getByText("Processing sizes…")).toBeVisible();
    await expectAccessible(page);
    // The 1-pixel image is smaller than the size, so the job writes it skipped and the
    // original stands in as the thumbnail.
    await expect(tile(page, /fresh\.png/).locator("img")).toHaveAttribute("src", /fresh/, { timeout: 15_000 });
    await expect(tile(page, /fresh\.png/).getByText("Processing sizes…")).toHaveCount(0);
  });

  test("in the list, processing shows beside the file's link, not in it", async ({ page, admin }) => {
    const slug = await pics(admin);
    const res = await admin.post(`/api/${slug}`, { multipart: { file: png("listed.png") } });
    expect(res.status(), await res.text()).toBe(201);
    // Every read answers as if the size job hadn't run yet.
    await page.route(new RegExp(`/api/${slug}(\\?|$)`), async (route) => {
      if (route.request().method() !== "GET") return route.continue();
      const r = await route.fetch();
      const body = (await r.json()) as { docs: Record<string, unknown>[] };
      for (const d of body.docs) d.sizes = { thumbnail: null };
      await route.fulfill({ response: r, json: body });
    });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await page.getByRole("button", { name: "List", exact: true }).click();
    const table = page.getByRole("region", { name: "Pictures" });
    await expect(table.getByRole("link", { name: "listed.png", exact: true })).toBeVisible();
    await expect(table.getByRole("row", { name: /listed\.png/ }).getByText("Processing sizes…")).toBeVisible();
    await expectAccessible(page);
  });

  test("inside a folder they can't file into, the zone says where files go, and they go there", async ({ page, admin }) => {
    // Editors may create files here, but only an Admin may set their folder.
    const slug = await pics(
      admin,
      {},
      {
        folders: true,
        fields: [
          { name: "alt", type: "text" },
          { name: "folder", type: "relationship", relationTo: "folders", access: { create: { role: "admin" }, update: { role: "admin" } } },
        ],
      },
    );
    const box = await post(admin, "/api/folders", { name: "Locked box", collections: [slug] });
    expect(box.status(), await box.text()).toBe(201);
    const { id: folder } = (await box.json()) as { id: string };
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/?folder=${folder}`);
    await expect(page.getByRole("group", { name: "Upload" }).getByText("Files you upload here go to All pictures, not this folder.")).toBeVisible();
    await chooser(page).setInputFiles([png("loose.png")]);
    await expect(uploads(page).getByText("loose.png uploaded")).toBeVisible();
    const made = (await docs(admin, slug)).find((d) => d.filename === "loose.png");
    expect(made?.folder ?? null).toBeNull();
    // At the top, where it went.
    await page.goto(`/admin/collections/${slug}/`);
    await expect(tile(page, /loose\.png/)).toBeVisible();
  });

  test("grid or list, remembered; search by filename; uploads go into the folder viewed", async ({ page, admin }) => {
    const slug = await pics(admin, {}, { folders: true });
    for (const name of ["apple.png", "pear.png"]) {
      const res = await admin.post(`/api/${slug}`, { multipart: { file: png(name) } });
      expect(res.status(), await res.text()).toBe(201);
    }
    const box = await post(admin, "/api/folders", { name: "Fruit box", collections: [slug] });
    expect(box.status(), await box.text()).toBe(201);
    const { id: folder } = (await box.json()) as { id: string };

    await signIn(page, "author");
    await page.goto(`/admin/collections/${slug}/`);
    await expect(page.getByRole("button", { name: "Grid" })).toHaveAttribute("aria-pressed", "true");
    await expect(tile(page, "Fruit box")).toBeVisible();
    await page.getByRole("button", { name: "List" }).click();
    await expect(page.getByRole("region", { name: "Pictures" }).getByRole("link", { name: "apple.png", exact: true })).toBeVisible();
    await expectAccessible(page);
    await page.reload();
    await expect(page.getByRole("button", { name: "List" })).toHaveAttribute("aria-pressed", "true");
    await page.getByRole("button", { name: "Grid" }).click();

    await page.getByLabel("Search pictures").fill("pear");
    await page.getByRole("button", { name: "Search" }).click();
    await expect(tile(page, /pear\.png/)).toBeVisible();
    await expect(tile(page, /apple\.png/)).toHaveCount(0);

    await page.goto(`/admin/collections/${slug}/?folder=${folder}`);
    await expect(page.getByText("This folder is empty.")).toBeVisible();
    await chooser(page).setInputFiles([png("filed.png")]);
    await expect(tile(page, /filed\.png/)).toBeVisible();
    const filed = (await docs(admin, slug)).find((d) => d.filename === "filed.png");
    expect(filed?.folder).toBe(folder);
  });

  test("a Viewer can browse but not upload (an Author uploads in the folder test)", async ({ page, admin }) => {
    const slug = await pics(admin);
    const res = await admin.post(`/api/${slug}`, { multipart: { file: png("seen.png") } });
    expect(res.status(), await res.text()).toBe(201);
    await signIn(page, "viewer");
    await page.goto(`/admin/collections/${slug}/`);
    await expect(tile(page, /seen\.png/)).toBeVisible();
    await expect(chooser(page)).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Upload", exact: true })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "Add from URL" })).toHaveCount(0);
    await expectAccessible(page);
  });
  test("once the file is sent, it can't be cancelled; the list matches the server", async ({ page, admin }) => {
    // Several sizes of a large image: the answer waits for them a while after the file is stored.
    const slug = await pics(admin, {
      imageSizes: [
        { name: "thumbnail", width: 300, height: 300 },
        { name: "card", width: 1200, height: 800 },
      ],
    });
    test.setTimeout(60_000);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await chooser(page).setInputFiles([{ name: "stored.png", mimeType: "image/png", buffer: bigPng(3000, 3000) }]);
    const item = uploads(page).getByRole("listitem").filter({ hasText: "stored.png" });
    await expect(item.getByText("Making sizes…")).toBeVisible({ timeout: 15_000 });
    await expect(item.getByRole("button", { name: /^Cancel/ })).toHaveCount(0);
    await expect(item.getByText("stored.png uploaded")).toBeVisible({ timeout: 30_000 });
    await expect(grid(page).getByRole("link")).toHaveText([/stored\.png/]);
    expect((await docs(admin, slug)).map((d) => d.filename)).toEqual(["stored.png"]);
  });

  test("an upload whose session ended asks for the password, then goes once", { tag: "@cross" }, async ({ page, admin }) => {
    const slug = await pics(admin);
    const user = await newUser(admin, "editor");
    await signIn(page, user);
    await page.goto(`/admin/collections/${slug}/`);
    await expect(page.getByText("No pictures yet")).toBeVisible();
    // Signed out everywhere else, as an Admin's "sign out everywhere" would.
    const other = await apiAs(user.email);
    const { docs: sessions } = (await (await other.get("/api/auth/sessions")).json()) as { docs: { id: string; current: boolean }[] };
    for (const s of sessions.filter((s) => !s.current)) expect((await other.delete(`/api/auth/sessions/${s.id}`)).ok()).toBe(true);
    await other.dispose();

    const posts: string[] = [];
    page.on("request", (r) => r.method() === "POST" && r.url().includes(`/api/${slug}`) && posts.push(r.url()));
    await chooser(page).setInputFiles([png("after-sign-in.png")]);
    const dialog = page.getByRole("dialog", { name: "Your session has expired" });
    await expect(dialog).toBeVisible();
    await expect(uploads(page).getByText("Waiting for you to sign in again")).toBeVisible();
    await dialog.getByLabel("Password", { exact: true }).fill(PASSWORD);
    await dialog.getByRole("button", { name: "Sign in" }).click();
    await expect(uploads(page).getByText("after-sign-in.png uploaded")).toBeVisible();
    await expect(tile(page, /after-sign-in\.png/)).toBeVisible();
    // The refused one, then the one replay.
    expect(posts).toHaveLength(2);
    expect((await docs(admin, slug)).map((d) => d.filename)).toEqual(["after-sign-in.png"]);
  });
});

/** A picture uploaded through the API: its id and what the server answered. */
async function stored(admin: APIRequestContext, slug: string, name: string, data: Record<string, unknown> = {}) {
  const res = await admin.post(`/api/${slug}?wait=true`, { multipart: { file: png(name), _data: JSON.stringify(data) } });
  expect(res.status(), await res.text()).toBe(201);
  return (await res.json()) as { id: string; filename: string; updatedAt: string };
}
const one = async (admin: APIRequestContext, slug: string, id: string) =>
  (await (await admin.get(`/api/${slug}/${id}?depth=0`)).json()) as Record<string, unknown> & { filename: string; updatedAt: string };
const panel = (page: Page) => page.getByRole("group", { name: "File", exact: true });

test.describe("the file edit screen", () => {
  test("replacing a published file changes the draft; the live one stays until Publish", async ({ page, admin }) => {
    // A shared collection: names of its own, so other browsers' runs don't number them.
    const tag = crypto.randomUUID().slice(0, 8);
    const [live, next] = [`live-${tag}.png`, `next-${tag}.png`];
    const doc = await stored(admin, "photos", live, { alt: "Live" });
    const pub = await admin.post(`/api/photos/${doc.id}/publish`, { data: {} });
    expect(pub.status(), await pub.text()).toBe(200);
    const read = async (draft: boolean) =>
      ((await (await admin.get(`/api/photos/${doc.id}?depth=0${draft ? "&draft=true" : ""}`)).json()) as { filename: string }).filename;
    await signIn(page, "editor");
    await page.goto(`/admin/collections/photos/${doc.id}/`);
    await expect(panel(page).getByText(live, { exact: true })).toBeVisible();
    await panel(page).getByLabel("Replace file").setInputFiles([png(next)]);
    await expect(panel(page).getByText("File replaced.")).toBeVisible();
    await expect(panel(page).getByText(next, { exact: true })).toBeVisible();
    expect([await read(false), await read(true)]).toEqual([live, next]);
    await page.getByRole("button", { name: "Publish changes" }).click();
    await expect(page.getByText("Published.")).toBeVisible();
    expect(await read(false)).toBe(next);
  });

  test("a Replace the server refuses for a field shows it on that field", async ({ page, admin }) => {
    const slug = await pics(admin, {}, { fields: [{ name: "alt", type: "text" }, { name: "code", type: "text", unique: true }] });
    await stored(admin, slug, "taken.png", { code: "A1" });
    const doc = await stored(admin, slug, "mine.png", { code: "B2" });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/${doc.id}/`);
    await page.getByLabel("Code").fill("A1");
    await panel(page).getByLabel("Replace file").setInputFiles([png("other.png")]);
    await expect(panel(page).getByRole("alert")).toContainText("Not replaced");
    const summary = page.locator(".summary");
    await expect(summary.getByRole("link", { name: /^Code:/ })).toBeVisible();
    await expect(page.locator('[data-path="code"] .field-error')).toBeVisible();
    expect((await one(admin, slug, doc.id)).filename).toBe("mine.png");
  });

  test("a file picked on create counts as a change when leaving", async ({ page, admin }) => {
    const slug = await pics(admin);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/new/`);
    await panel(page).getByLabel("Choose a file").setInputFiles([png("unsaved.png")]);
    let asked = "";
    page.once("dialog", (d) => {
      asked = d.message();
      void d.dismiss();
    });
    await page.getByRole("link", { name: "Pictures" }).first().click();
    await expect.poll(() => asked).toContain("Leave without saving");
    await expect(page).toHaveURL(new RegExp(`/collections/${slug}/new/$`));
  });

  test("the preview fills the panel's width at phone size, and stays short", async ({ page, admin }) => {
    const slug = await pics(admin);
    const doc = await stored(admin, slug, "wide.png");
    await page.setViewportSize({ width: 375, height: 800 });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/${doc.id}/`);
    const box = await panel(page).boundingBox();
    const preview = await panel(page).locator(".preview").boundingBox();
    expect(box && preview).toBeTruthy();
    // Edge to edge inside the panel's border.
    expect(Math.abs(preview!.x - box!.x - 1)).toBeLessThanOrEqual(1);
    expect(Math.abs(preview!.width - (box!.width - 2))).toBeLessThanOrEqual(1);
    // 56vw, plus its top and bottom border.
    expect(preview!.height).toBeLessThanOrEqual(0.56 * 375 + 2);
  });

  test("hideFileInputOnCreate with a file still required: the server's word, as plain text", async ({ page, admin }) => {
    const slug = await pics(admin, { hideFileInputOnCreate: true });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/new/`);
    await page.getByRole("button", { name: "Create" }).click();
    const summary = page.locator(".summary");
    await expect(summary.getByText(/^File:/)).toBeVisible();
    await expect(summary.getByRole("link", { name: /^File:/ })).toHaveCount(0);
  });

  test("replace file keeps the document and bumps updatedAt", { tag: "@cross" }, async ({ page, admin }) => {
    const slug = await pics(admin);
    const doc = await stored(admin, slug, "cat.png", { alt: "A cat" });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/${doc.id}/`);
    await expect(panel(page).getByText("cat.png", { exact: true })).toBeVisible();
    await expect(panel(page).getByText("image/png")).toBeVisible();
    await expect(panel(page).getByText("1 × 1 px").first()).toBeVisible();
    await expect(panel(page).getByRole("img", { name: "A cat" })).toBeVisible();
    await expectAccessible(page);

    await panel(page).getByLabel("Replace file").setInputFiles([png("dog.png")]);
    await expect(panel(page).getByText("File replaced.")).toBeVisible();
    await expect(panel(page).getByText("dog.png", { exact: true })).toBeVisible();
    const after = await one(admin, slug, doc.id);
    expect(after.filename).toBe("dog.png");
    expect(after.alt).toBe("A cat");
    expect(Date.parse(after.updatedAt)).toBeGreaterThan(Date.parse(doc.updatedAt));
    // Saving again goes on the new time: no stale question.
    await page.getByLabel("Alt").fill("A dog");
    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page.getByText("Saved.")).toBeVisible();
    expect((await one(admin, slug, doc.id)).alt).toBe("A dog");
    expect((await docs(admin, slug)).length).toBe(1);
  });

  test("a replacement refused for its type or size keeps the old file", async ({ page, admin }) => {
    const slug = await pics(admin, { mimeTypes: ["image/*"], filesizeLimit: 200 });
    const doc = await stored(admin, slug, "keep.png");
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/${doc.id}/`);
    const input = panel(page).getByLabel("Replace file");
    await input.setInputFiles([pdf("menu.pdf")]);
    await expect(panel(page).getByRole("alert")).toHaveText("menu.pdf is application/pdf; this collection takes image/*.");
    await input.setInputFiles([{ name: "big.png", mimeType: "image/png", buffer: Buffer.alloc(500) }]);
    await expect(panel(page).getByRole("alert")).toContainText("big.png is 500 bytes");
    await expect(panel(page).getByText("keep.png", { exact: true })).toBeVisible();
    expect((await one(admin, slug, doc.id)).filename).toBe("keep.png");
    await expectAccessible(page);
  });

  test("a replacement on a stale document asks first", async ({ page, admin }) => {
    const slug = await pics(admin);
    const doc = await stored(admin, slug, "first.png", { alt: "Old" });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/${doc.id}/`);
    await expect(panel(page).getByText("first.png", { exact: true })).toBeVisible();
    const res = await admin.patch(`/api/${slug}/${doc.id}`, { data: { alt: "Changed there" } });
    expect(res.status(), await res.text()).toBe(200);
    await panel(page).getByLabel("Replace file").setInputFiles([png("second.png")]);
    const dialog = page.getByRole("dialog", { name: "Changed since you opened it" });
    await expect(dialog).toBeVisible();
    await expect(dialog).toContainText("Alt");
    await dialog.getByRole("button", { name: "Save my changes" }).click();
    await expect(panel(page).getByText("File replaced.")).toBeVisible();
    const after = await one(admin, slug, doc.id);
    expect([after.filename, after.alt]).toEqual(["second.png", "Changed there"]);
  });

  test("the dashboard's Upload opens the file create screen", async ({ page }) => {
    await signIn(page, "editor");
    await page.goto("/admin/");
    await page.getByRole("link", { name: "Upload" }).first().click();
    await expect(page).toHaveURL(/\/admin\/collections\/library\/new\/$/);
    await expect(page.getByRole("heading", { name: "Add new file", level: 1 })).toBeVisible();
    await expect(panel(page).getByText("Choose a file")).toBeVisible();
    await expectAccessible(page);
  });

  test("the file create screen asks for the file and the required alt", async ({ page, admin }) => {
    const slug = await pics(admin, {}, { fields: [{ name: "alt", type: "text", required: true }] });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/new/`);
    await page.getByRole("button", { name: "Create" }).click();
    const summary = page.locator(".summary");
    await expect(summary.getByRole("link", { name: /^File:/ })).toBeVisible();
    await expect(summary.getByRole("link", { name: /^Alt:/ })).toBeVisible();
    await summary.getByRole("link", { name: /^File:/ }).click();
    await expect(panel(page).getByLabel("Choose a file")).toBeFocused();
    await panel(page).getByLabel("Choose a file").setInputFiles([png("made.png")]);
    await expect(panel(page).getByText("made.png", { exact: true })).toBeVisible();
    await page.getByLabel("Alt").fill("Made here");
    await page.getByRole("button", { name: "Create" }).click();
    await expect(page).toHaveURL(new RegExp(`/admin/collections/${slug}/[0-9a-f-]{36}/$`));
    await expect(panel(page).getByRole("img", { name: "Made here" })).toBeVisible();
    const [made] = await docs(admin, slug);
    expect([made.filename, made.alt]).toEqual(["made.png", "Made here"]);
  });

  test("hideFileInputOnCreate leaves no file input; hideRemoveFile no Replace file", async ({ page, admin }) => {
    const slug = await pics(admin, { hideFileInputOnCreate: true, hideRemoveFile: true });
    const doc = await stored(admin, slug, "fixed.png");
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/new/`);
    await expect(page.getByRole("heading", { name: "Add new picture", level: 1 })).toBeVisible();
    await expect(chooser(page)).toHaveCount(0);
    await page.goto(`/admin/collections/${slug}/${doc.id}/`);
    await expect(panel(page).getByText("fixed.png", { exact: true })).toBeVisible();
    await expect(panel(page).getByLabel("Replace file")).toHaveCount(0);
  });
});

test.describe("the upload field", () => {
  /** A collection with an upload field, a hasMany one, and one inside an array's rows. */
  async function posts(admin: APIRequestContext, to: string) {
    const slug = `uposts_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
    const res = await admin.post("/api/admin/collections", {
      data: {
        slug,
        labels: { singular: "Story", plural: "Stories" },
        admin: { hidden: true, useAsTitle: "title" },
        fields: [
          { name: "title", type: "text" },
          { name: "hero", type: "upload", relationTo: to, displayPreview: true },
          { name: "extras", type: "upload", relationTo: to, hasMany: true },
          { name: "gallery", type: "array", fields: [{ name: "image", type: "upload", relationTo: to }] },
        ],
      },
    });
    expect(res.status(), await res.text()).toBe(201);
    return slug;
  }

  test("upload field picks from the library dialog, by keyboard", { tag: "@cross" }, async ({ page, admin }) => {
    const lib = await pics(admin, {}, { folders: true });
    const cat = await stored(admin, lib, "cat.png", { alt: "A cat" });
    await stored(admin, lib, "dog.png", { alt: "A dog" });
    const box = await post(admin, "/api/folders", { name: "Pets box", collections: [lib] });
    expect(box.status(), await box.text()).toBe(201);
    const { id: folder } = (await box.json()) as { id: string };
    await stored(admin, lib, "fish.png", { alt: "A fish", folder });
    const slug = await posts(admin, lib);
    const made = await admin.post(`/api/${slug}`, { data: { title: "Pets" } });
    const { id } = (await made.json()) as { id: string };

    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/${id}/`);
    const hero = page.locator('[data-path="hero"]');
    const open = hero.getByRole("button", { name: "Choose from library" });
    await expect(hero.getByRole("link", { name: "cat.png" })).toHaveCount(0);
    await expect(open).toBeVisible();
    await expectAccessible(page);
    await open.focus();
    await page.keyboard.press("Enter");
    const dialog = page.getByRole("dialog", { name: "Choose from pictures" });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("button", { name: "cat.png" })).toBeVisible();
    await expect(dialog.getByRole("img", { name: "A cat" })).toBeVisible();
    await expect(dialog.getByRole("button", { name: "A cat, cat.png", exact: true })).toBeVisible();
    await expectAccessible(page);
    // A folder opens in place; the file filed there shows, and the trail leads back.
    await dialog.getByRole("button", { name: /Pets box/ }).click();
    await expect(dialog.getByRole("button", { name: "fish.png" })).toBeVisible();
    await expect(dialog.getByRole("button", { name: "cat.png" })).toHaveCount(0);
    await dialog.getByRole("button", { name: "All pictures" }).click();
    await expect(dialog.getByRole("button", { name: "cat.png" })).toBeVisible();
    // Tab only, to the file, and Enter chooses it.
    for (let i = 0; i < 20; i++) {
      if ((await page.evaluate(() => document.activeElement?.textContent?.trim())) === "cat.png") break;
      await tab(page);
    }
    await page.keyboard.press("Enter");
    await expect(dialog).toBeHidden();
    await expect(open).toBeFocused();
    await expect(hero.getByRole("link", { name: "cat.png" })).toBeVisible();
    await expect(hero.locator("li img")).toBeVisible();

    // Escape closes it without choosing.
    await page.locator('[data-path="extras"]').getByRole("button", { name: "Choose from library" }).click();
    await expect(dialog).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();

    await page.getByRole("button", { name: "Save", exact: true }).click();
    await expect(page.getByText("Saved.")).toBeVisible();
    const saved = (await (await admin.get(`/api/${slug}/${id}?depth=0`)).json()) as Record<string, unknown>;
    expect(saved.hero).toBe(cat.id);
  });

  test("an upload field inside an array row, and Upload new in the dialog", async ({ page, admin }) => {
    const lib = await pics(admin);
    const dog = await stored(admin, lib, "dog.png");
    const slug = await posts(admin, lib);
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/new/`);
    await page.getByLabel("Title").fill("Row story");
    await page.locator('[data-path="gallery"]').getByRole("button", { name: "Add row" }).click();
    const row = page.locator('[data-path="gallery.0.image"]');
    await row.getByRole("button", { name: "Choose from library" }).click();
    const dialog = page.getByRole("dialog", { name: "Choose from pictures" });
    await dialog.getByRole("button", { name: "Upload new" }).click();
    await dialog.locator('input[type="file"]').setInputFiles([png("fresh.png")]);
    // Chosen as soon as it's uploaded; a single field closes the dialog.
    await expect(dialog).toBeHidden();
    await expect(row.getByRole("link", { name: "fresh.png" })).toBeVisible();
    await row.getByRole("button", { name: "Choose from library" }).click();
    await dialog.getByRole("button", { name: "dog.png" }).click();
    await expect(dialog).toBeHidden();
    await expect(row.getByRole("link", { name: "dog.png" })).toBeVisible();
    await page.getByRole("button", { name: "Create" }).click();
    await expect(page).toHaveURL(new RegExp(`/admin/collections/${slug}/[0-9a-f-]{36}/$`));
    const [saved] = (await (await admin.get(`/api/${slug}?depth=0`)).json()).docs as { gallery: { image: string }[] }[];
    expect(saved.gallery[0].image).toBe(dog.id);
  });

  test("folders as tiles; New folder", async ({ page, admin }) => {
    const slug = await pics(admin, {}, { folders: true });
    await signIn(page, "editor");
    await page.goto(`/admin/collections/${slug}/`);
    await page.getByRole("button", { name: "New folder" }).click();
    await page.getByRole("button", { name: "Create folder" }).click();
    await expect(page.getByLabel("Folder name")).toHaveAttribute("aria-invalid", "true");
    await expect(page.getByText("Enter a name for the folder.")).toBeVisible();
    await expect(page.getByLabel("Folder name")).toBeFocused();
    await page.getByLabel("Folder name").fill("Holiday");
    await page.getByRole("button", { name: "Create folder" }).click();
    await expect(tile(page, "Holiday")).toBeVisible();
    await expectAccessible(page);
    await tile(page, "Holiday").click();
    await expect(page.getByRole("navigation", { name: "Breadcrumb" }).getByText("Holiday")).toBeVisible();
    await expect(page.getByText("This folder is empty.")).toBeVisible();
  });
});

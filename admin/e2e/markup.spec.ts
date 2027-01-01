import type { APIRequestContext, BrowserContext, Page } from "@playwright/test";
import { PASSWORD, apiAs, expect, expectAccessible, signIn, test, uniqueTitle } from "./fixtures.ts";
import { PNG, pics } from "./media.ts";

// No value anyone can store, in a field, a schema, a user or a session, runs as markup in any
// admin view (G4 item 8). The admin has no `{@html}` (a lint error, lint.test.ts) and no
// `innerHTML`; this holds the rest: every view a hostile value reaches shows it as text, with no
// element or attribute made from it and nothing run. The CSP's script-src is held to exactly
// `'self' 'nonce-…'` (so no unsafe-inline or unsafe-eval) by
// the_nonce_differs_per_response_and_matches_every_script in crates/tachyon-api/tests/admin_serving.rs.

/** Each payload would set `window.__pwned`, open a dialog, or both, if it ever ran. */
const PAYLOADS = [
  `<img src=x onerror="__pwned=1;alert(1)">`,
  `"><svg onload="__pwned=2;alert(2)">`,
  `{@html '<b onclick=__pwned=3>b</b>'}`,
  `javascript:__pwned=4`,
  `</script><script>__pwned=5;alert(5)</script>`,
  "`${__pwned=6}` {{constructor.constructor('__pwned=7')()}}",
  `</style><style>*{background:url(x) red}</style>`,
  `x{width:expression(__pwned=8)}`,
];
const H = PAYLOADS.join(" ");
/** A hostile value told apart from the others by `tag`. */
const h = (tag: string) => `${tag} ${H}`;

const id = () => `${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;

/** Every dialog and page error the test's pages see; each must stay empty. */
type Seen = { dialogs: string[] };

/** Records dialogs on every page `context` opens, and hooks `window.onerror` before the app loads. */
async function watch(context: BrowserContext, seen: Seen) {
  context.on("page", (p) => p.on("dialog", (d) => void (seen.dialogs.push(d.message()), d.dismiss())));
  for (const p of context.pages()) p.on("dialog", (d) => void (seen.dialogs.push(d.message()), d.dismiss()));
  await context.addInitScript(() => {
    const w = window as unknown as { __errors: string[] };
    w.__errors = [];
    window.onerror = (message) => void w.__errors.push(String(message));
    window.addEventListener("error", (e: Event) => {
      // A script's error: window.onerror has it.
      if (e instanceof ErrorEvent) return;
      // A picture, script or frame that failed to load: one a payload made would show here.
      // (A stylesheet is the app's own, which page.route can upset in Chromium; see fixtures.ts.)
      const el = e.target instanceof Element ? e.target : null;
      if (el && /^(img|script|iframe|object|embed)$/.test(el.localName)) w.__errors.push(`<${el.localName} src="${el.getAttribute("src") ?? ""}"> failed to load`);
    }, true);
  });
}

/** What the page has made from a payload: elements, attributes or a run. Empty when inert. */
const madeFromMarkup = (page: Page) =>
  page.evaluate(() => {
    const bad: string[] = [];
    const w = window as unknown as { __pwned?: unknown; __errors?: string[] };
    if (w.__pwned !== undefined) bad.push(`window.__pwned = ${String(w.__pwned)}`);
    for (const e of w.__errors ?? []) bad.push(`error: ${e}`);
    for (const el of document.querySelectorAll("*")) {
      for (const a of el.attributes) {
        if (/^on/i.test(a.name)) bad.push(`<${el.localName} ${a.name}>`);
        // A picture may be a data: URL (img-src allows it); a link, form or frame may not.
        const url = /^(href|src|action|formaction|xlink:href|data)$/i.test(a.name);
        if (url && /^\s*(javascript|vbscript):/i.test(a.value)) bad.push(`<${el.localName} ${a.name}="${a.value}">`);
        if (url && el.localName !== "img" && /^\s*data:/i.test(a.value)) bad.push(`<${el.localName} ${a.name}="${a.value}">`);
        if (a.name === "srcdoc") bad.push(`<${el.localName} srcdoc>`);
        if (a.name === "style" && /expression|url\(|__pwned/i.test(a.value)) bad.push(`<${el.localName} style="${a.value}">`);
      }
      // An element a payload would make, or one that would run it.
      if (el.localName === "script" && el.textContent?.includes("__pwned")) bad.push("<script> from a payload");
      if (el.localName === "style" && /url\(x\) red|expression\(/.test(el.textContent ?? "")) bad.push("<style> from a payload");
      if (/^(iframe|object|embed|base|meta|link)$/.test(el.localName) && [...el.attributes].some((a) => a.value.includes("__pwned"))) bad.push(`<${el.localName}> from a payload`);
    }
    if (document.querySelector("img[src='x'], svg[onload], b[onclick]")) bad.push("a payload's element");
    return bad;
  });

/** Nothing on the page came from markup, and no dialog opened. */
async function inert(page: Page, seen: Seen) {
  expect(await madeFromMarkup(page)).toEqual([]);
  expect(seen.dialogs, "dialogs").toEqual([]);
}

async function make(api: APIRequestContext, slug: string, data: Record<string, unknown>) {
  let res = await api.post(`/api/${slug}`, { data });
  for (let i = 0; res.status() === 409 && i < 100 && (await res.text()).includes("fields just changed"); i++) {
    await new Promise((r) => setTimeout(r, 50));
    res = await api.post(`/api/${slug}`, { data });
  }
  expect(res.status(), await res.text()).toBe(201);
  return ((await res.json()) as { id: string }).id;
}

const richText = (text: string) => ({
  type: "doc",
  content: [{ type: "paragraph", content: [{ type: "text", text, marks: [{ type: "link", attrs: { href: "https://example.com/ok" } }] }] }],
});

/** A hidden collection with every field kind, every label, option label, block label and
 * description hostile, keeping drafts so it has history. Returns its slug and plural label. */
async function hostileCollection(admin: APIRequestContext, lib: string) {
  const slug = `xss_${id()}`;
  const plural = h(`Plural ${slug}`);
  const res = await admin.post("/api/admin/collections", {
    data: {
      slug,
      labels: { singular: h("Singular"), plural },
      versions: { drafts: true },
      admin: { hidden: true, useAsTitle: "title", description: h("Collection description"), defaultColumns: ["title", "body", "size", "side", "story", "photo", "parent", "updatedAt"] },
      fields: [
        { name: "title", type: "text", label: h("Title label"), admin: { description: h("Title description") } },
        { name: "body", type: "textarea", label: h("Body label") },
        { name: "count", type: "number", label: h("Count label") },
        { name: "done", type: "boolean", label: h("Done label") },
        { name: "day", type: "date", label: h("Day label") },
        { name: "mail", type: "email", label: h("Mail label") },
        { name: "site", type: "url", label: h("Site label") },
        { name: "size", type: "select", label: h("Size label"), options: [{ label: h("Small option"), value: "small" }, "large"] },
        { name: "side", type: "radio", label: h("Side label"), options: [{ label: h("Left option"), value: "left" }, "right"] },
        { name: "story", type: "richText", label: h("Story label") },
        { name: "photo", type: "upload", label: h("Photo label"), relationTo: lib },
        { name: "parent", type: "relationship", label: h("Parent label"), relationTo: slug },
        { name: "extras", type: "group", label: h("Group label"), fields: [{ name: "note", type: "text", label: h("Note label") }] },
        { name: "items", type: "array", label: h("Array label"), fields: [{ name: "cell", type: "text", label: h("Cell label") }] },
        {
          name: "layout",
          type: "blocks",
          label: h("Blocks label"),
          blocks: [{ slug: "hero", labels: { singular: h("Hero block"), plural: h("Hero blocks") }, fields: [{ name: "heading", type: "text", label: h("Heading label") }] }],
        },
        { type: "row", fields: [{ name: "left", type: "text", label: h("Left label") }] },
        { type: "collapsible", label: h("Collapsible label"), fields: [{ name: "inside", type: "text", label: h("Inside label") }] },
        { type: "tabs", tabs: [{ label: h("Tab label"), fields: [{ name: "lede", type: "text", label: h("Lede label") }] }] },
        { name: "snippet", type: "code", label: h("Code label") },
        { name: "data", type: "json", label: h("JSON label") },
        { name: "spot", type: "point", label: h("Point label") },
        { name: "children", type: "join", label: h("Join label"), collection: slug, on: "parent" },
      ],
    },
  });
  expect(res.status(), await res.text()).toBe(201);
  return { slug, plural };
}

/** A document holding a hostile value in each field that takes text, tagged `v`. */
const values = (v: string, parent: string, photo: string) => ({
  title: h(`${v} title`),
  body: h(`${v} body`),
  count: 1,
  done: true,
  day: "2026-12-14T10:30:00.000Z",
  mail: "a@example.com",
  site: "https://example.com/a",
  size: "small",
  side: "left",
  story: richText(h(`${v} story`)),
  photo,
  parent,
  extras: { note: h(`${v} note`) },
  items: [{ cell: h(`${v} cell`) }],
  layout: [{ blockType: "hero", heading: h(`${v} heading`) }],
  inside: h(`${v} inside`),
  lede: h(`${v} lede`),
  snippet: h(`${v} code`),
  data: { [h(`${v} key`)]: h(`${v} json`) },
  spot: [1, 2],
});

/** Each text value of `v` in its control, as the edit screen and the trashed document show them. */
async function controls(page: Page, v: ReturnType<typeof values>) {
  const field = (label: string) => page.getByLabel(h(label), { exact: true });
  await expect(field("Title label")).toHaveValue(v.title);
  await expect(field("Body label")).toHaveValue(v.body);
  await expect(page.getByRole("textbox", { name: h("Story label"), exact: true })).toHaveText(v.story.content[0].content[0].text);
  await expect(field("Note label")).toHaveValue(v.extras.note);
  await expect(field("Cell label")).toHaveValue(v.items[0].cell);
  await expect(field("Heading label")).toHaveValue(v.layout[0].heading);
  await expect(field("Inside label")).toHaveValue(v.inside);
  await expect(field("Lede label")).toHaveValue(v.lede);
  await expect(field("Code label")).toHaveValue(v.snippet);
  expect(JSON.parse(await field("JSON label").inputValue())).toEqual(v.data);
}

/** Shows the hidden collection `slug` in this page's sidebar and dashboard: the labels are the
 * server's own; only `hidden` is turned off, and only here, so no other test sees it. */
async function unhide(page: Page, slug: string) {
  await page.route(/\/api\/admin\/collections(\?.*)?$/, async (route) => {
    const response = await route.fetch();
    const json = (await response.json()) as { docs?: { schema: { slug: string; admin?: { hidden?: boolean } } }[] };
    for (const { schema } of json.docs ?? []) if (schema.slug === slug && schema.admin) schema.admin.hidden = false;
    await route.fulfill({ response, json });
  });
}

test.describe("a value never runs as markup", () => {
  let made: string[] = [];
  /** API paths to delete after the test, such as a user and then their role. */
  let gone: string[] = [];
  test.afterEach(async ({ admin }) => {
    for (const path of gone) await admin.delete(path);
    gone = [];
    // Last made first: the posts link to the library.
    for (const slug of made.reverse()) {
      const res = await admin.get(`/api/admin/collections/${slug}`);
      if (!res.ok()) continue;
      const { schemaVersion } = (await res.json()) as { schemaVersion: number };
      await admin.delete(`/api/admin/collections/${slug}?schemaVersion=${schemaVersion}&confirm=true`);
    }
    made = [];
  });

  test("the check itself sees each payload run as markup", async ({ page }) => {
    const seen: Seen = { dialogs: [] };
    await watch(page.context(), seen);
    // A page of no CSP, where markup made from the payloads runs, so the check has something to see.
    await page.setContent(`<p>${PAYLOADS.join(" ")}</p><a href="javascript:void 0">x</a><p style="width:expression(1)">y</p>`);
    await expect.poll(() => seen.dialogs.length).toBeGreaterThan(0);
    const found = await madeFromMarkup(page);
    for (const sign of ["window.__pwned", "<img onerror>", "<svg onload>", "<script> from a payload", "<style> from a payload", '<a href="javascript:void 0">', "a payload's element"]) {
      expect(found.some((f) => f.startsWith(sign)), `${sign} in ${JSON.stringify(found)}`).toBe(true);
    }
  });

  test("every field kind's value, label and option shows as text in the list, edit, history, diff and Trash", { tag: "@cross" }, async ({ page, admin }) => {
    test.slow();
    const seen: Seen = { dialogs: [] };
    await watch(page.context(), seen);
    const lib = await pics(admin);
    made.push(lib);
    const file = await admin.post(`/api/${lib}`, {
      multipart: { file: { name: `<img src=x onerror="__pwned=9">.png`, mimeType: "image/png", buffer: PNG }, _data: JSON.stringify({ alt: h("Alt text") }) },
    });
    expect(file.status(), await file.text()).toBe(201);
    const photo = (await file.json()) as { id: string; filename: string };
    const { slug, plural } = await hostileCollection(admin, lib);
    made.push(slug);
    const parent = await make(admin, slug, { title: h("Parent title") });
    // Plain before and hostile after, so the diff's added side holds each payload whole.
    const before = { ...values("Before", parent, photo.id), title: "Before title", body: "Before body", story: richText("Before story") };
    const docId = await make(admin, slug, before);
    const after = values("After", parent, photo.id);
    const saved = await admin.patch(`/api/${slug}/${docId}`, { data: after });
    expect(saved.status(), await saved.text()).toBe(200);

    await signIn(page, "admin");

    // The list, as a table and stacked at 320 px.
    for (const width of [1280, 320]) {
      await page.setViewportSize({ width, height: 900 });
      await page.goto(`/admin/collections/${slug}/`);
      await expect(page.getByRole("heading", { level: 1 })).toHaveText(plural);
      await expect(page.getByRole("link", { name: after.title, exact: true })).toBeVisible();
      const main = page.getByRole("main");
      await expect(main).toContainText(h("Collection description"));
      for (const text of [after.body, h("Small option"), h("Left option"), h("After story").slice(0, 80), photo.filename, h("Parent title")]) await expect(main).toContainText(text);
      await inert(page, seen);
      await expectAccessible(page);
    }
    await page.setViewportSize({ width: 1280, height: 900 });

    // The edit screen: each value in its control, each label and option as text.
    await page.goto(`/admin/collections/${slug}/${docId}/`);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(after.title);
    await controls(page, after);
    await expect(page.getByRole("radio", { name: h("Left option"), exact: true })).toBeChecked();
    const form = page.getByRole("main");
    for (const text of [h("Title description"), h("Small option"), h("Parent title"), photo.filename, h("Group label"), h("Array label"), h("Blocks label"), h("Hero block"), h("After heading"), h("Collapsible label"), h("Tab label"), h("Point label"), h("Join label"), h("Day label")]) {
      await expect(form).toContainText(text);
    }
    // A rich text link is stored and shown with its web address only.
    await page.getByRole("textbox", { name: h("Story label"), exact: true }).getByText(h("After story")).click();
    await expect(page.getByRole("group", { name: "Link at the cursor" }).getByRole("link")).toHaveAttribute("href", "https://example.com/ok");
    await inert(page, seen);
    await expectAccessible(page);

    // History: the versions, and the diff between them.
    await page.goto(`/admin/collections/${slug}/${docId}/history/`);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(`History of “${after.title}”`);
    await page.getByRole("radiogroup", { name: "Versions" }).getByRole("radio").nth(1).check();
    const diff = page.getByRole("table", { name: /^Changes from / });
    await expect(diff).toBeVisible();
    for (const text of [h("Title label"), h("Body label"), h("Story label"), H]) await expect(diff).toContainText(text);
    await expect(diff.locator("ins").first()).toContainText(PAYLOADS[0]);
    await inert(page, seen);
    await expectAccessible(page);

    // The Trash, its list and the trashed document.
    const gone = await admin.delete(`/api/${slug}/${docId}`);
    expect(gone.status(), await gone.text()).toBe(204);
    await page.goto(`/admin/collections/${slug}/?status=trash`);
    await expect(page.getByRole("main")).toContainText(after.title);
    await inert(page, seen);
    await expectAccessible(page);
    await page.goto(`/admin/collections/${slug}/trash/${docId}/`);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(after.title);
    await controls(page, after);
    await inert(page, seen);
    await expectAccessible(page);
  });

  test("names, roles, sessions, locks, the sidebar and the dashboard show hostile text as text", { tag: "@cross" }, async ({ page, admin, newContext }) => {
    test.slow();
    const seen: Seen = { dialogs: [] };
    await watch(page.context(), seen);
    const lib = await pics(admin);
    made.push(lib);
    const { slug, plural } = await hostileCollection(admin, lib);
    made.push(slug);
    const role = `xss_${id()}`;
    const roleName = h("Role name");
    const madeRole = await admin.post("/api/admin/roles", { data: { slug: role, name: roleName, abilities: { content: "all", schemas: false, users: false } } });
    expect(madeRole.status(), await madeRole.text()).toBe(201);
    const who = { name: `Mallory ${id()} ${H}`, email: `mallory-${id()}@e2e.test` };
    const user = await admin.post("/api/users", { data: { ...who, password: PASSWORD, role } });
    expect(user.status(), await user.text()).toBe(201);
    const whoId = ((await user.json()) as { id: string }).id;
    gone.push(`/api/users/${whoId}`, `/api/admin/roles/${role}`);

    // Their own pages, in a browser whose user agent is hostile too: the sessions list shows it.
    const theirs = await newContext({ userAgent: `Mozilla/5.0 ${H}` });
    await watch(theirs, seen);
    const them = await theirs.newPage();
    await unhide(them, slug);
    await signIn(them, { email: who.email });
    const title = h(`Dashboard ${uniqueTitle()}`);
    const api = await apiAs(who.email);
    const docId = await make(api, slug, { title });
    await them.reload();
    // The sidebar and the dashboard.
    await expect(them.getByRole("navigation").getByRole("link", { name: plural, exact: true })).toBeVisible();
    await expect(them.getByRole("region", { name: "Recently edited" }).getByRole("link", { name: title, exact: true })).toBeVisible();
    await expect(them.getByRole("region", { name: "At a glance" })).toContainText(plural);
    await expect(them.getByRole("banner")).toContainText(who.name);
    await inert(them, seen);
    await expectAccessible(them);
    for (const width of [1280, 320]) {
      await them.setViewportSize({ width, height: 900 });
      await them.goto("/admin/account/");
      await expect(them.getByRole("main")).toContainText(who.name);
      await expect(them.getByRole("main")).toContainText(roleName);
      await inert(them, seen);
      await expectAccessible(them);
      await them.goto("/admin/account/security/");
      await expect(them.getByRole("main")).toContainText("Unknown device");
      // The agent is kept as a tooltip: an attribute's value, never markup.
      expect(await them.getByRole("main").evaluate((m, ua) => [...m.querySelectorAll("[title]")].some((e) => e.getAttribute("title")?.startsWith(ua)), `Mozilla/5.0 ${PAYLOADS[0]}`)).toBe(true);
      await inert(them, seen);
      await expectAccessible(them);
    }

    // Theirs as others see it: the users list, roles, the history list and their lock.
    await signIn(page, "admin");
    await page.goto(`/admin/collections/users/?search=${encodeURIComponent(who.name.split(" ")[1])}`);
    await expect(page.getByRole("link", { name: who.name, exact: true })).toBeVisible();
    await expect(page.getByRole("main")).toContainText(roleName);
    await inert(page, seen);
    await page.goto(`/admin/collections/users/${whoId}/`);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(who.name);
    await inert(page, seen);
    await page.goto("/admin/settings/roles/");
    await expect(page.getByRole("main")).toContainText(roleName);
    await inert(page, seen);
    await expectAccessible(page);
    await page.goto(`/admin/collections/${slug}/${docId}/history/`);
    await expect(page.getByRole("radio", { name: new RegExp(`^Draft · ${who.name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")} · `) })).toHaveCount(1);
    await inert(page, seen);
    const lock = await api.post(`/api/${slug}/${docId}/lock`, { data: { takeOver: true } });
    expect(lock.status(), await lock.text()).toBe(200);
    await page.goto(`/admin/collections/${slug}/${docId}/`);
    await expect(page.getByRole("dialog")).toContainText(who.name);
    await inert(page, seen);
    await expectAccessible(page);
    await api.dispose();
  });

  test("a value the server refuses stays text when it reaches the admin anyway", { tag: "@cross" }, async ({ page, admin }) => {
    const seen: Seen = { dialogs: [] };
    await watch(page.context(), seen);
    const lib = await pics(admin);
    made.push(lib);
    const { slug } = await hostileCollection(admin, lib);
    made.push(slug);

    // The server refuses these outright.
    const refused = async (path: string, data: unknown) => expect((await admin.post(path, { data })).status()).toBe(422);
    await refused("/api/admin/collections", { slug: "x<img>", fields: [{ name: "t", type: "text" }] });
    await refused("/api/admin/collections", { slug: `w_${id()}`, fields: [{ name: "w", type: "text", admin: { width: "50%;background:url(x)" } }] });
    await refused(`/api/${slug}`, { site: "javascript:__pwned=1" });
    await refused(`/api/${slug}`, { mail: `"<svg onload=alert(1)>"@e2e.test` });
    await refused("/api/users", { name: "x", email: `"<svg onload=alert(1)>"@e2e.test`, password: PASSWORD, role: "editor" });
    const link = (href: string) => ({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "Go", marks: [{ type: "link", attrs: { href } }] }] }] });
    await refused(`/api/${slug}`, { story: link("javascript:__pwned=1") });
    await refused(`/api/${slug}`, { story: link(`https://example.com/"><img src=x onerror=alert(1)>`) });
    await refused(`/api/${slug}`, { story: { type: "doc", content: [{ type: "paragraph", attrs: { onclick: "__pwned=1" }, content: [{ type: "text", text: "x" }] }] } });
    await refused(`/api/${slug}`, { story: { type: "doc", content: [{ type: "image", attrs: { src: "javascript:__pwned=1" } }] } });

    // Older data, or a bug: the same values put into the server's answers here.
    const docId = await make(admin, slug, { title: h("Injected") });
    const story = {
      type: "doc",
      content: [
        { type: "paragraph", content: [{ type: "text", text: "Script link", marks: [{ type: "link", attrs: { href: "javascript:__pwned=1;alert(1)" } }] }] },
        { type: "paragraph", content: [{ type: "text", text: "Data link", marks: [{ type: "link", attrs: { href: "data:text/html,<script>alert(1)</script>" } }] }] },
        { type: "paragraph", content: [{ type: "text", text: "Quote link", marks: [{ type: "link", attrs: { href: `https://example.com/"><img src=x onerror=alert(1)>` } }] }] },
      ],
    };
    await page.route(new RegExp(`/api/${slug}/${docId}(\\?.*)?$`), async (route) => {
      if (route.request().method() !== "GET") return route.fallback();
      const response = await route.fetch();
      const json = (await response.json()) as Record<string, unknown>;
      await route.fulfill({ response, json: { ...json, site: "javascript:__pwned=1;alert(1)", story } });
    });
    await page.route(new RegExp(`/api/${slug}(\\?.*)?$`), async (route) => {
      const response = await route.fetch();
      const json = (await response.json()) as { docs?: Record<string, unknown>[] };
      for (const d of json.docs ?? []) Object.assign(d, { site: "javascript:__pwned=1;alert(1)", story });
      await route.fulfill({ response, json });
    });
    await page.route(/\/api\/admin\/collections(\?.*)?$/, async (route) => {
      const response = await route.fetch();
      const json = (await response.json()) as { docs?: { schema: { slug: string; admin?: Record<string, unknown>; fields: { name?: string; admin?: Record<string, unknown> }[] } }[] };
      for (const { schema } of json.docs ?? []) {
        if (schema.slug !== slug) continue;
        schema.admin = { ...schema.admin, defaultColumns: ["title", "site", "story"] };
      }
      await route.fulfill({ response, json });
    });

    await signIn(page, "admin");
    await page.goto(`/admin/collections/${slug}/`);
    await expect(page.getByRole("link", { name: h("Injected"), exact: true })).toBeVisible();
    await expect(page.getByRole("main")).toContainText("javascript:__pwned=1;alert(1)");
    await inert(page, seen);
    await page.goto(`/admin/collections/${slug}/${docId}/`);
    await expect(page.getByLabel(h("Site label"), { exact: true })).toHaveValue("javascript:__pwned=1;alert(1)");
    const editor = page.getByRole("textbox", { name: h("Story label"), exact: true });
    await expect(editor).toContainText("Quote link");
    // The link bar offers no web address it wouldn't store.
    for (const text of ["Script link", "Data link", "Quote link"]) {
      await editor.getByText(text).click();
      const bar = page.getByRole("group", { name: "Link at the cursor" });
      await expect(bar).toBeVisible();
      for (const a of await bar.getByRole("link").all()) expect(await a.getAttribute("href")).toMatch(/^https?:\/\//);
      await inert(page, seen);
    }
  });

  // The server refuses any `admin.width` but a size (above), and the admin keeps only a size
  // too: it writes the width into a style attribute, where anything else would add declarations.
  test("a long unbroken name wraps, so the roles table never scrolls sideways", { tag: "@cross" }, async ({ page, admin }) => {
    const role = `wide_${id()}`;
    const made = await admin.post("/api/admin/roles", { data: { slug: role, name: "W".repeat(200), abilities: { content: "all", schemas: false, users: false } } });
    expect(made.status(), await made.text()).toBe(201);
    gone.push(`/api/admin/roles/${role}`);
    await signIn(page, "admin");
    await page.goto("/admin/settings/roles/");
    await expect(page.getByRole("main").getByText("W".repeat(40), { exact: false }).first()).toBeVisible();
    // A table wider than its box scrolls, and its box is then a Tab stop.
    const wide = await page.getByRole("main").locator("table").evaluateAll((tables) =>
      tables.map((t) => t.parentElement!).filter((box) => box.scrollWidth > box.clientWidth).length,
    );
    expect(wide, "a roles table scrolls sideways").toBe(0);
    // A box that doesn't scroll is no Tab stop; at 320 px the table scrolls, and its box is one.
    const custom = page.getByRole("region", { name: "Custom" });
    await expect(custom).not.toHaveAttribute("tabindex");
    await page.setViewportSize({ width: 320, height: 720 });
    await expect(custom).toHaveAttribute("tabindex", "0");
  });

  test("a field width the server would refuse adds nothing to the style", async ({ page, admin }) => {
    const seen: Seen = { dialogs: [] };
    await watch(page.context(), seen);
    const lib = await pics(admin);
    made.push(lib);
    const { slug } = await hostileCollection(admin, lib);
    made.push(slug);
    await page.route(/\/api\/admin\/collections(\?.*)?$/, async (route) => {
      const response = await route.fetch();
      type F = { name?: string; type?: string; admin?: Record<string, unknown>; fields?: F[] };
      const json = (await response.json()) as { docs?: { schema: { slug: string; fields: F[] } }[] };
      const bad = "50%; background: url(x); width: expression(__pwned=1)";
      // A field's own wrapper, a collapsible's and a tab set's, and a column of a row.
      for (const { schema } of json.docs ?? [])
        if (schema.slug === slug)
          for (const f of schema.fields) {
            if (f.name === "title" || f.type === "collapsible" || f.type === "tabs") f.admin = { ...f.admin, width: bad };
            if (f.type === "row") for (const c of f.fields ?? []) c.admin = { ...c.admin, width: bad };
          }
      await route.fulfill({ response, json });
    });
    await signIn(page, "admin");
    await page.goto(`/admin/collections/${slug}/new/`);
    await expect(page.getByLabel(h("Title label"), { exact: true })).toBeVisible();
    await expect(page.getByLabel(h("Left label"), { exact: true })).toBeVisible();
    await inert(page, seen);
  });
});

import AxeBuilder from "@axe-core/playwright";
import { test as base, errors, expect, request as newRequest } from "@playwright/test";
import type { APIRequestContext, BrowserContext, BrowserContextOptions, Page } from "@playwright/test";
import { BASE, freePort, startServer } from "./server.ts";
import { startProxy } from "./tls-proxy.ts";

export { BASE, expect };

/** Every account the suite makes has this password. */
export const PASSWORD = "e2e-correct-horse-battery";
export const ADMIN = { email: "admin@e2e.test", name: "Ada Admin" };
export type Role = "admin" | "editor" | "author" | "viewer";
/** The accounts seed.setup.ts makes, besides the Admin from setup.spec.ts. */
export const USERS: Record<Role, { email: string; name: string }> = {
  admin: ADMIN,
  editor: { email: "editor@e2e.test", name: "Eddie Editor" },
  author: { email: "author@e2e.test", name: "Aubrey Author" },
  viewer: { email: "viewer@e2e.test", name: "Vic Viewer" },
};

/** A title no other test or run uses. */
export const uniqueTitle = (prefix = "E2E") =>
  `${prefix} ${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;

/** Fails the test on any CSP violation in the context's pages: that's how a run-time
 * `<style>` or an inline script would show. */
async function watchCsp(context: BrowserContext, seen: string[]) {
  await context.exposeBinding("tachyonCspViolation", (_source, text: string) => {
    seen.push(text);
  });
  await context.addInitScript(() => {
    document.addEventListener("securitypolicyviolation", (e) => {
      // No source file: code the test evaluated, not the app's. With any page.route in a
      // browser's first test, Chromium won't let the page's own stylesheet be read, so axe
      // fetches it again into a <style>, which the CSP blocks.
      if (!e.sourceFile) return;
      const report = (window as unknown as { tachyonCspViolation: (t: string) => void }).tachyonCspViolation;
      report(`${e.effectiveDirective} blocked ${e.blockedURI || "inline"} at ${e.sourceFile}:${e.lineNumber}`);
    });
  });
}

/** An API client signed in as `email`, sending the admin's Origin as a browser would. */
export async function apiAs(email: string, password = PASSWORD, baseURL = BASE): Promise<APIRequestContext> {
  const api = await newRequest.newContext({ baseURL, ignoreHTTPSErrors: true, extraHTTPHeaders: { origin: baseURL } });
  const res = await api.post("/api/auth/login", { data: { email, password } });
  expect(res.status(), await res.text()).toBe(200);
  return api;
}

/** Slugs of the collections the running test made on the shared install, or undefined between
 * tests (a beforeAll's collection outlives one test, so it isn't counted). Each worker is a
 * process of its own, so this is the worker's. Only the `admin` fixture's posts and the pages'
 * are counted: one made through `apiAs` or a bare `request.newContext` stays, as a slug every
 * project shares must (content-types.spec's `new`). */
let made: string[] | undefined;

const COLLECTIONS = `${BASE}/api/admin/collections`;

/** Counts a made collection on the shared install toward the running test. */
function noteMade(url: string, ok: boolean, data: () => unknown) {
  if (!ok || new URL(url, BASE).href !== COLLECTIONS) return;
  const slug = (data() as { slug?: unknown } | null)?.slug;
  if (typeof slug === "string") made?.push(slug);
}

/** Drops what the test made. Left behind, a whole run leaves hundreds, and every sign-in
 * reads every schema: late in a run under load, sign-in alone outlasted the 5 s expect. */
async function dropMade(admin: () => Promise<APIRequestContext>) {
  let left = made?.reverse() ?? [];
  made = undefined;
  if (!left.length) return;
  const api = await admin();
  // Last made first, again while any drop is refused for a link from one not dropped yet:
  // a schema changed later can link to one made after it.
  // shortcut: two that link to each other are both refused and left (a few a run, from
  // review.spec), not unlinked first; unlink them here if that ever adds up.
  while (left.length) {
    const refused: string[] = [];
    const why: { slug: string; status: number; text: string; code: unknown }[] = [];
    for (const slug of left) {
      const res = await api.get(`/api/admin/collections/${slug}`);
      if (res.status() === 404) continue; // the test dropped it itself
      expect(res.status(), await res.text()).toBe(200);
      const { schema, schemaVersion } = (await res.json()) as { schema: { kind?: string }; schemaVersion: number };
      // Any collection's folders, folders on or not; a block's or a global's can't be named.
      if ((schema.kind ?? "collection") === "collection") await dropFolders(api, slug);
      const gone = await api.delete(`/api/admin/collections/${slug}?schemaVersion=${schemaVersion}&confirm=true`);
      if (gone.ok()) continue;
      refused.push(slug);
      const text = await gone.text();
      why.push({ slug, status: gone.status(), text, code: codeOf(text) });
    }
    if (refused.length === left.length) {
      const said = why.map((w) => `${w.slug}: ${w.status} ${w.text}`).join("\n");
      expect(why.every((w) => w.status === 409 && w.code === "referenced"), `dropping what the test made:\n${said}`).toBe(true);
      break;
    }
    left = refused;
  }
}

/** A problem answer's `code`, if it's JSON that has one. */
function codeOf(text: string): unknown {
  try {
    return (JSON.parse(text) as { code?: unknown } | null)?.code;
  } catch {
    return undefined;
  }
}

/** Deletes the folders only `slug` may hold, with their contents moved out: left, its drop
 * would widen them to hold any collection, and they'd show in other tests' lists. */
async function dropFolders(api: APIRequestContext, slug: string) {
  // Each pass deletes at least one, so this bounds a test of up to 100 x 20 folders.
  for (let pass = 0; ; pass++) {
    expect(pass, `folders of ${slug} still there after 20 passes`).toBeLessThan(20);
    const res = await api.get(`/api/folders?where[collections][contains]=${slug}&limit=100&depth=0`);
    expect(res.status(), await res.text()).toBe(200);
    const { docs } = (await res.json()) as { docs: { id: string; collections: string[] }[] };
    // One that another collection may hold too doesn't widen; it goes with the last of them.
    const only = docs.filter((f) => f.collections.length === 1);
    if (!only.length) return;
    for (const { id } of only) {
      const trashed = await api.delete(`/api/folders/${id}?moveContentsTo=root`);
      expect(trashed.ok(), `trashing folder ${id}: ${await trashed.text()}`).toBe(true);
      const gone = await api.delete(`/api/folders/trash/${id}`);
      expect(gone.ok(), `deleting folder ${id}: ${await gone.text()}`).toBe(true);
    }
  }
}

/** Counts the collections the context's pages make (a builder's Create) toward the test. */
function watchMade(context: BrowserContext) {
  context.on("response", (r) => {
    if (r.request().method() !== "POST") return;
    noteMade(r.url(), r.ok(), () => {
      try {
        return r.request().postDataJSON();
      } catch {
        return null; // not JSON, so not a collection the builder made
      }
    });
  });
}

/** How long a first visit may go without committing before it's made again. A first visit
 * commits in well under a second, even on a busy runner. */
const STALL_MS = 10_000;

/** WebKit on Linux sometimes never commits a navigation that switches browsing context group
 * (https://bugs.webkit.org/show_bug.cgi?id=327297), and a new page's first visit to the admin
 * always switches: about:blank has no Cross-Origin-Opener-Policy and the admin sends one. The
 * page stays on about:blank, with no response, until the test times out: about 1 first visit
 * in 500 under load. So a first visit that hasn't committed in STALL_MS is made again, once;
 * the second commits. Later visits stay in the admin's group: the suite opens nothing else. */
function revisitStalledFirstVisits(context: BrowserContext) {
  if (context.browser()?.browserType().name() !== "webkit") return;
  context.on("page", (page) => {
    const goto = page.goto.bind(page);
    page.goto = async (url, options) => {
      if (page.url() !== "about:blank" || options?.timeout !== undefined) return goto(url, options);
      let response;
      try {
        response = await goto(url, { ...options, waitUntil: "commit", timeout: STALL_MS });
      } catch (e) {
        if (!(e instanceof errors.TimeoutError) || page.url() !== "about:blank") throw e;
        console.warn(`WebKit left ${url} uncommitted after ${STALL_MS}ms (WebKit bug 327297); visiting again`);
        return goto(url, options);
      }
      const until = options?.waitUntil ?? "load";
      if (until !== "commit") await page.waitForLoadState(until);
      return response;
    };
  });
}

type Fixtures = {
  /** Another browser context like the test's own, its CSP watched too; closed afterwards. */
  newContext: (opts?: BrowserContextOptions) => Promise<BrowserContext>;
  /** Drops the collections the test made once it ends, after its pages have closed. */
  dropsMade: void;
};
type WorkerFixtures = {
  /** The API as the seeded Admin. */
  admin: APIRequestContext;
  /** The Admin's API for dropping, signed in at its first use, once a worker (none yet when
   * setup.spec runs). */
  dropper: () => Promise<APIRequestContext>;
};

export const test = base.extend<Fixtures & { csp: string[] }, WorkerFixtures>({
  // eslint-disable-next-line no-empty-pattern -- Playwright reads the fixtures from the pattern.
  csp: async ({}, use) => {
    const seen: string[] = [];
    await use(seen);
    expect(seen, "CSP violations").toEqual([]);
  },
  // Auto, so it's set up before any context and torn down after they've all closed.
  dropsMade: [
    async ({ dropper }, use) => {
      made = [];
      try {
        await use();
      } finally {
        await dropMade(dropper);
      }
    },
    { auto: true },
  ],
  context: async ({ context, csp }, use) => {
    await watchCsp(context, csp);
    watchMade(context);
    revisitStalledFirstVisits(context);
    await use(context);
  },
  // A route handler still running when the test ends (a list that keeps polling, say) meets a
  // closed page; what it throws then says nothing about the test, so it's dropped.
  page: async ({ page }, use) => {
    await use(page);
    await page.unrouteAll({ behavior: "ignoreErrors" });
  },
  newContext: async (
    { browser, csp, contextOptions, baseURL, ignoreHTTPSErrors, viewport, userAgent, deviceScaleFactor, isMobile, hasTouch, locale },
    use,
  ) => {
    const opened: BrowserContext[] = [];
    // The project's `use` (its device, baseURL and https setting), as the test's own context has.
    const project = { baseURL, ignoreHTTPSErrors, viewport, userAgent, deviceScaleFactor, isMobile, hasTouch, locale };
    await use(async (opts) => {
      const context = await browser.newContext({ ...contextOptions, ...project, ...opts });
      await watchCsp(context, csp);
      watchMade(context);
      revisitStalledFirstVisits(context);
      opened.push(context);
      return context;
    });
    for (const c of opened) await c.close();
  },
  dropper: [
    // eslint-disable-next-line no-empty-pattern -- as above
    async ({}, use) => {
      let api: Promise<APIRequestContext> | undefined;
      try {
        await use(() => (api ??= apiAs(ADMIN.email)));
      } finally {
        await (await api?.catch(() => undefined))?.dispose();
      }
    },
    { scope: "worker" },
  ],
  admin: [
    // eslint-disable-next-line no-empty-pattern -- as above
    async ({}, use) => {
      const api = await apiAs(ADMIN.email);
      const post = api.post.bind(api);
      api.post = async (url, options) => {
        const res = await post(url, options);
        noteMade(url, res.ok(), () => options?.data);
        return res;
      };
      await use(api);
      await api.dispose();
    },
    { scope: "worker" },
  ],
});

/** Runs axe with the WCAG 2.2 AA tags on what the page shows now; any violation fails. */
export async function expectAccessible(page: Page): Promise<void> {
  const { violations } = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21aa", "wcag22aa"]).analyze();
  expect(violations).toEqual([]);
}

/** Turns autosave off on this page, for a test about a save by hand. Save draft is disabled
 * while the form is clean, so a step that stalls past the interval (a slow runner) lets the
 * autosave save first, and the click then waits on a button with nothing left to do. Call it
 * before the page loads the schemas: `drafts: true` keeps drafts without the autosave. */
export async function withoutAutosave(page: Page): Promise<void> {
  await page.route("**/api/admin/collections", async (route) => {
    const response = await route.fetch();
    const json = (await response.json()) as { docs: { schema: { versions?: { drafts?: unknown } } }[] };
    let changed = 0;
    for (const { schema } of json?.docs ?? []) {
      const versions = schema?.versions;
      const drafts = versions?.drafts as { autosave?: unknown } | null | undefined;
      if (!versions || typeof drafts !== "object" || !drafts?.autosave) continue;
      versions.drafts = true;
      changed++;
    }
    // Otherwise the test would run with autosave on and pass or flake as before, unnoticed.
    if (!changed) throw new Error("withoutAutosave: no autosaving collection in GET /api/admin/collections, so autosave is still on. Did the response shape change?");
    await route.fulfill({ response, json });
  });
}

/** Moves focus back one stop. macOS WebKit skips links and buttons on a plain Tab unless Safari's
 * "Press Tab to highlight each item" is on; Alt (Option) with Tab reaches them either way. Linux
 * WebKit stops on every control, as Chromium and Firefox do, so it gets the plain key. */
export async function shiftTab(page: Page): Promise<void> {
  await page.keyboard.press(macWebKit(page) ? "Alt+Shift+Tab" : "Shift+Tab");
}

/** Moves focus on one stop, reaching every control on macOS WebKit too (see `shiftTab`). */
export async function tab(page: Page): Promise<void> {
  await page.keyboard.press(macWebKit(page) ? "Alt+Tab" : "Tab");
}

const macWebKit = (page: Page) => process.platform === "darwin" && page.context().browser()?.browserType().name() === "webkit";

/** The top bar's account menu button, "Name (Role)", there whenever someone is signed in. */
export const accountMenu = (page: Page) => page.getByRole("banner").getByRole("button", { name: /\(\w+\)$/ });

/** Signs out through the account menu. */
export async function signOut(page: Page): Promise<void> {
  await accountMenu(page).click();
  await page.getByRole("button", { name: "Sign out" }).click();
}

/** Signs in through the sign-in page, landing on the dashboard. */
export async function signIn(page: Page, role: Role | { email: string }, base = ""): Promise<void> {
  const email = typeof role === "string" ? USERS[role].email : role.email;
  await page.goto(`${base}/admin/sign-in/`);
  await page.getByLabel("Email").fill(email);
  await page.getByLabel("Password", { exact: true }).fill(PASSWORD);
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page).toHaveURL(/\/admin\/$/);
}

/** A role of its own that manages people but may only touch its own content. */
export async function managerRole(admin: APIRequestContext) {
  const role = `people_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 4)}`;
  const made = await admin.post("/api/admin/roles", { data: { slug: role, name: `People manager ${role}`, abilities: { content: "own", schemas: false, users: true } } });
  expect(made.status(), await made.text()).toBe(201);
  return role;
}

/** A new account of `role` (built in or custom) that no other test uses, made through `/api/users`. */
export async function newUser(admin: APIRequestContext, role: string, name = uniqueTitle(role)) {
  const email = `${name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}@e2e.test`;
  const res = await admin.post("/api/users", { data: { name, email, password: PASSWORD, role } });
  expect(res.status(), await res.text()).toBe(201);
  const { id } = (await res.json()) as { id: string };
  return { id, email, name };
}

/** An empty install of its own, server and proxy, for a test that can't share the main one. */
export async function ownInstall(opts: { lockoutAttempts?: number | null; env?: Record<string, string> } = {}) {
  const port = await freePort();
  const base = `https://localhost:${port}`;
  const server = await startServer({ ...opts, publicUrl: base });
  const proxy = await startProxy(server.url, port);
  return {
    base,
    /** Its database's URL. */
    db: server.db,
    /** What `POST /api/setup` needs, and the link to setup with it, as the server would log. */
    setupToken: server.setupToken,
    setupLink: `${base}/admin/setup#token=${server.setupToken}`,
    async stop() {
      await proxy.stop();
      await server.stop();
    },
  };
}

/** The shared install's setup token, from global-setup.ts. */
export const sharedSetupToken = (): string => process.env.TACHYON_E2E_SETUP_TOKEN ?? "";

/** Fills in and sends step 1 of the setup wizard: `token` goes in the Setup token field, which
 * a screen opened from the setup link doesn't show. */
export async function createAccount(page: Page, token?: string): Promise<void> {
  if (token !== undefined) await page.getByLabel("Setup token").fill(token);
  await page.getByLabel("Name").fill(ADMIN.name);
  await page.getByLabel("Email").fill(ADMIN.email);
  await page.getByLabel("Password", { exact: true }).fill(PASSWORD);
  await page.getByRole("button", { name: "Create account" }).click();
}

/** One field of every kind the type picker offers, for a collection called `slug`: the join
 * and the virtual read through its own `parent` link, so it needs nothing else. */
export const everyKind = (slug: string) => [
  { name: "title", type: "text", label: "Title" },
  { name: "body", type: "textarea", label: "Body" },
  { name: "count", type: "number", label: "Count" },
  { name: "done", type: "boolean", label: "Done" },
  { name: "day", type: "date", label: "Day" },
  { name: "mail", type: "email", label: "Mail" },
  { name: "site", type: "url", label: "Site" },
  { name: "path", type: "slug", label: "Path", from: "title" },
  { name: "size", type: "select", label: "Size", options: ["small", "large"] },
  { name: "side", type: "radio", label: "Side", options: ["left", "right"] },
  { name: "story", type: "richText", label: "Story" },
  { name: "photo", type: "upload", label: "Photo", relationTo: "library" },
  { name: "parent", type: "relationship", label: "Parent", relationTo: slug },
  { name: "extras", type: "group", label: "Extras", fields: [{ name: "note", type: "text", label: "Note" }] },
  { name: "items", type: "array", label: "Items", fields: [{ name: "cell", type: "text", label: "Cell" }] },
  { name: "layout", type: "blocks", label: "Layout", blocks: [{ slug: "hero", labels: { singular: "Hero", plural: "Heroes" }, fields: [{ name: "heading", type: "text", label: "Heading" }] }] },
  { type: "row", fields: [{ name: "left", type: "text", label: "Left" }] },
  { type: "collapsible", label: "More", fields: [{ name: "hidden", type: "text", label: "Hidden" }] },
  { type: "tabs", tabs: [{ label: "Main", fields: [{ name: "lede", type: "text", label: "Lede" }] }] },
  { name: "snippet", type: "code", label: "Snippet" },
  { name: "data", type: "json", label: "Data" },
  { name: "spot", type: "point", label: "Spot" },
  { name: "children", type: "join", label: "Children", collection: slug, on: "parent" },
  { name: "parentTitle", type: "text", label: "Parent title", virtual: "parent.title" },
];

/** A hidden collection of its own keeping drafts, called Articles, with a required title, so a
 * test's revisions, Trash and locks are its alone. `make` adds a post, sent again while the
 * server answers that the fields just changed (other workers adding collections), and returns
 * its ID; `drop` removes the collection. */
export async function draftsCollection(admin: APIRequestContext, prefix: string) {
  const slug = `${prefix}_${Date.now().toString(36)}${crypto.randomUUID().slice(0, 5)}`;
  const res = await admin.post("/api/admin/collections", {
    data: { slug, labels: { singular: "Article", plural: "Articles" }, admin: { hidden: true }, versions: { drafts: true }, fields: [{ name: "title", type: "text", required: true }] },
  });
  expect(res.status(), await res.text()).toBe(201);
  const make = async (title: string) => {
    let made = await admin.post(`/api/${slug}`, { data: { title } });
    for (let i = 0; made.status() === 409 && i < 100 && (await made.text()).includes("fields just changed"); i++) {
      await new Promise((r) => setTimeout(r, 50));
      made = await admin.post(`/api/${slug}`, { data: { title } });
    }
    expect(made.status(), await made.text()).toBe(201);
    return ((await made.json()) as { id: string }).id;
  };
  const drop = async () => {
    const left = await admin.get(`/api/admin/collections/${slug}`);
    if (!left.ok()) return;
    const { schemaVersion } = (await left.json()) as { schemaVersion: number };
    await admin.delete(`/api/admin/collections/${slug}?schemaVersion=${schemaVersion}&confirm=true`);
  };
  return { slug, make, drop };
}

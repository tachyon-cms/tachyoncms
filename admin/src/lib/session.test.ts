import { afterEach, beforeEach, expect, test, vi } from "vitest";

type Route = (init: RequestInit) => Response;
let routes: Record<string, Route[]>;
const fetchMock = vi.fn(async (url: string, init: RequestInit = {}) => {
  const key = `${init.method ?? "GET"} ${url}`;
  const next = routes[key]?.shift();
  if (!next) throw new Error(`unexpected ${key}`);
  return next(init);
});
const json = (status: number, body: unknown, type = "application/json") => () =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": type } });
const problem = (status: number, extra: object = {}) =>
  json(status, { title: "Refused", status, ...extra }, "application/problem+json");
const on = (key: string, ...answers: Route[]) => (routes[key] = [...(routes[key] ?? []), ...answers]);
const sent = (key: string) => fetchMock.mock.calls.filter(([u, i]) => `${i?.method ?? "GET"} ${u}` === key).length;

const ann = { id: "u1", email: "ann@example.com", role: "admin", name: "Ann" };
const bob = { id: "u2", email: "bob@example.com", role: "editor", name: "Bob" };
const access = {
  collections: { posts: { read: true, create: true, update: "conditional", delete: false, fields: { title: { read: true, update: true } } } },
  globals: { site: { read: true, update: true } },
  schemas: true,
  users: true,
};

const posts = { id: "c1", schemaVersion: 1, schema: { slug: "posts", fields: [] }, builtin: false, dataOnly: [] };

let s: typeof import("./session.svelte.ts");

// One bus per test, so a channel left open by an earlier test's module hears nothing.
let bus: Set<FakeChannel>;
class FakeChannel {
  onmessage: ((e: MessageEvent) => void) | null = null;
  constructor(readonly name: string) {
    bus.add(this);
  }
  postMessage(data: unknown) {
    for (const c of bus) if (c !== this && c.name === this.name) c.onmessage?.(new MessageEvent("message", { data }));
  }
  close() {
    bus.delete(this);
  }
}

beforeEach(async () => {
  vi.resetModules();
  routes = {};
  fetchMock.mockClear();
  vi.stubGlobal("fetch", fetchMock);
  vi.stubGlobal("location", { origin: "https://cms.test", replace: vi.fn() });
  bus = new Set();
  vi.stubGlobal("BroadcastChannel", FakeChannel);
  s = await import("./session.svelte.ts");
});
afterEach(() => vi.unstubAllGlobals());

async function signedIn() {
  on("GET /api/auth/me", json(200, ann));
  on("GET /api/access", json(200, access));
  on("GET /api/admin/collections", json(200, { docs: [posts] }));
  expect(await s.loadSession()).toBe("ok");
}

test("signed out: access and schemas aren't fetched", async () => {
  on("GET /api/auth/me", problem(401));
  expect(await s.loadSession()).toBe("signed-out");
  expect(fetchMock).toHaveBeenCalledOnce();
  expect(s.session.me).toBeNull();
});

test("signed in: me, access and schemas are held", async () => {
  await signedIn();
  expect(s.session.me?.email).toBe("ann@example.com");
  expect(s.session.schemas).toEqual([posts]);
  expect(s.can("posts", "update")).toBe(true);
  expect(s.can("posts", "delete")).toBe(false);
  expect(s.can("site", "update")).toBe(true);
  expect(s.can("nothing", "create")).toBe(false);
  expect(s.fieldAccess("posts", "title")).toEqual({ read: true, create: false, update: true });
  expect(s.fieldAccess("posts", "secret")).toEqual({ read: false, create: false, update: false });
});

test("a 404 for a sidebar collection means the content model changed", async () => {
  await signedIn();
  on("GET /api/nothing", problem(404));
  await s.heldRequest("GET", "/api/nothing").catch(() => {});
  expect(s.session.modelChanged).toBe(false);
  on("GET /api/posts/9", problem(404));
  await s.heldRequest("GET", "/api/posts/9").catch(() => {}); // a document, not the collection
  expect(s.session.modelChanged).toBe(false);
  on("GET /api/posts", problem(404));
  await s.heldRequest("GET", "/api/posts").catch(() => {});
  expect(s.session.modelChanged).toBe(true);
});

test("a 422 naming an unknown field means the content model changed", async () => {
  await signedIn();
  on("PATCH /api/posts/1", problem(422, { errors: [{ path: "title", message: "is required" }] }));
  await s.heldRequest("PATCH", "/api/posts/1", { json: {} }).catch(() => {});
  expect(s.session.modelChanged).toBe(false);
  on("PATCH /api/posts/1", problem(422, { errors: [{ path: "subtitle", message: "unknown field" }] }));
  await s.heldRequest("PATCH", "/api/posts/1", { json: {} }).catch(() => {});
  expect(s.session.modelChanged).toBe(true);
});

test("login 200 then me 401 reports the cookie and checks me only once", async () => {
  on("POST /api/auth/login", json(200, { user: ann }));
  on("GET /api/auth/me", problem(401));
  expect(await s.signIn("ann@example.com", "pw")).toBe("cookie");
  expect(sent("GET /api/auth/me")).toBe(1);
});

test("a 403 with code origin names publicUrl and this origin", async () => {
  on("GET /api/setup", json(200, { needed: false, publicUrl: "https://localhost:3443" }));
  await s.loadSetup();
  on("POST /api/auth/logout", problem(403, { code: "origin", detail: "cross-site" }));
  const e = await s.signOut().catch((e: unknown) => e);
  const { text } = s.errorText(e);
  expect(text).toContain("https://localhost:3443");
  expect(text).toContain("https://cms.test");
  expect(location.replace).not.toHaveBeenCalled();
});

test("sign-out loads the sign-in page, after a 401 too", async () => {
  on("POST /api/auth/logout", () => new Response(null, { status: 204 }), problem(401));
  await s.signOut();
  await s.signOut();
  expect(location.replace).toHaveBeenCalledTimes(2);
  expect(location.replace).toHaveBeenCalledWith("/admin/sign-in/");
});

test("same user after re-sign-in: held write sent once", async () => {
  await signedIn();
  on("PATCH /api/posts/1", problem(401), json(200, { id: "1" }));
  on("GET /api/auth/me", problem(401));
  const held = s.heldRequest("PATCH", "/api/posts/1", { json: { title: "x" } });
  await vi.waitFor(() => expect(s.session.expired).toBe(true));
  on("POST /api/auth/login", json(200, { user: ann }));
  on("GET /api/auth/me", json(200, ann), json(200, ann)); // the dialog's, then the one before sending
  expect(await s.reSignIn("ann@example.com", "pw")).toBe("same");
  expect(await held).toEqual({ id: "1" });
  expect(sent("PATCH /api/posts/1")).toBe(2);
  expect(s.session.expired).toBe(false);
  const login = fetchMock.mock.calls.find(([u]) => u === "/api/auth/login");
  expect(JSON.parse(String(login?.[1]?.body)).email).toBe("ann@example.com");
});

test("held: any send (an upload, say) is replayed once the same user signs back in", async () => {
  await signedIn();
  const { ApiError } = await import("#lib/api/errors.ts");
  const send = vi
    .fn<() => Promise<string>>()
    .mockRejectedValueOnce(new ApiError({ status: 401, title: "Signed out" }))
    .mockResolvedValueOnce("stored");
  const onHold = vi.fn();
  on("GET /api/auth/me", problem(401));
  const held = s.held(send, "/api/media", { onHold });
  await vi.waitFor(() => expect(s.session.expired).toBe(true));
  expect(onHold).toHaveBeenCalledTimes(1);
  on("POST /api/auth/login", json(200, { user: ann }));
  on("GET /api/auth/me", json(200, ann), json(200, ann));
  expect(await s.reSignIn("ann@example.com", "pw")).toBe("same");
  expect(await held).toBe("stored");
  expect(send).toHaveBeenCalledTimes(2);
});

test("held: an abort while waiting for the sign-in rejects at once, and nothing is resent", async () => {
  await signedIn();
  const { ApiError } = await import("#lib/api/errors.ts");
  const send = vi.fn<() => Promise<string>>().mockRejectedValue(new ApiError({ status: 401, title: "Signed out" }));
  on("GET /api/auth/me", problem(401));
  const ctl = new AbortController();
  const held = s.held(send, "/api/media", { signal: ctl.signal });
  await vi.waitFor(() => expect(s.session.expired).toBe(true));
  ctl.abort();
  await expect(held).rejects.toMatchObject({ name: "AbortError" });
  on("POST /api/auth/login", json(200, { user: ann }));
  on("GET /api/auth/me", json(200, ann));
  expect(await s.reSignIn("ann@example.com", "pw")).toBe("same");
  expect(send).toHaveBeenCalledTimes(1);
});

test("other user: held write dropped, never sent", async () => {
  await signedIn();
  on("PATCH /api/posts/1", problem(401));
  on("GET /api/auth/me", problem(401));
  const held = s.heldRequest("PATCH", "/api/posts/1", { json: { title: "x" } });
  await vi.waitFor(() => expect(s.session.expired).toBe(true));
  // Bob's email, typed into the dialog: the login goes as typed, and `me` says it isn't Ann.
  on("POST /api/auth/login", json(200, { user: bob }));
  on("GET /api/auth/me", json(200, bob));
  expect(await s.reSignIn("bob@example.com", "pw")).toBe("other");
  await expect(held).rejects.toMatchObject({ status: 401 });
  expect(sent("PATCH /api/posts/1")).toBe(1);
  expect(s.session.otherUser).toBe("Bob");
  expect(s.session.me?.id).toBe("u1");
  expect(s.session.switched).toBe(true);
  const login = fetchMock.mock.calls.find(([u]) => u === "/api/auth/login");
  expect(JSON.parse(String(login?.[1]?.body)).email).toBe("bob@example.com");
});

test("an email changed in another session: the dialog signs in with the new one, and the held write goes", async () => {
  await signedIn();
  on("PATCH /api/posts/1", problem(401), json(200, { id: "1" }));
  on("GET /api/auth/me", problem(401));
  const held = s.heldRequest("PATCH", "/api/posts/1", { json: { title: "x" } });
  await vi.waitFor(() => expect(s.session.expired).toBe(true));
  const moved = { ...ann, email: "ann@new.example" };
  on("POST /api/auth/login", json(200, { user: moved }));
  on("GET /api/auth/me", json(200, moved), json(200, moved));
  expect(await s.reSignIn("ann@new.example", "pw")).toBe("same");
  expect(await held).toEqual({ id: "1" });
  expect(sent("PATCH /api/posts/1")).toBe(2);
  const login = fetchMock.mock.calls.find(([u]) => u === "/api/auth/login");
  expect(JSON.parse(String(login?.[1]?.body)).email).toBe("ann@new.example");
  expect(s.session.me?.email).toBe("ann@new.example");
});

test("a refusal while still signed in isn't held", async () => {
  await signedIn();
  on("PATCH /api/posts/1", problem(403));
  on("GET /api/auth/me", json(200, ann));
  await expect(s.heldRequest("PATCH", "/api/posts/1", { json: {} })).rejects.toMatchObject({ status: 403 });
  expect(s.session.expired).toBe(false);
});

test("a focus check that finds the session dead opens the dialog", async () => {
  vi.stubGlobal("document", Object.assign(new EventTarget(), { visibilityState: "visible" }));
  vi.resetModules();
  s = await import("./session.svelte.ts");
  await signedIn();
  on("GET /api/auth/me", problem(401));
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.waitFor(() => expect(s.session.expired).toBe(true));
});

test("a focus check that finds another user signed in switches the tab away and blocks writes", async () => {
  vi.stubGlobal("document", Object.assign(new EventTarget(), { visibilityState: "visible" }));
  vi.resetModules();
  s = await import("./session.svelte.ts");
  await signedIn();
  on("GET /api/auth/me", json(200, bob), json(200, bob));
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.waitFor(() => expect(s.session.otherUser).toBe("Bob"));
  expect(s.session.switched).toBe(true);
  expect(s.session.expired).toBe(true);
  const { request } = await import("#lib/api/client.ts");
  await expect(request("PATCH", "/api/posts/1", { json: {} })).rejects.toMatchObject({ status: 401 });
  await expect(s.heldRequest("POST", "/api/posts", { json: {} })).rejects.toMatchObject({ status: 401 });
  expect(sent("PATCH /api/posts/1") + sent("POST /api/posts")).toBe(0);
  on("GET /api/posts", json(200, { docs: [] }));
  await expect(request("GET", "/api/posts")).resolves.toEqual({ docs: [] });
});

test("a 403 on something read, then me as another user, isn't a plain refusal", async () => {
  await signedIn();
  on("GET /api/posts/1", json(200, { id: "1" }));
  await s.heldRequest("GET", "/api/posts/1");
  on("PATCH /api/posts/1", problem(403));
  on("GET /api/auth/me", json(200, bob), json(200, bob));
  await expect(s.heldRequest("PATCH", "/api/posts/1", { json: {} })).rejects.toMatchObject({
    status: 401,
    title: "Your unsaved changes weren't saved, because someone else is signed in now.",
  });
  expect(s.session.switched).toBe(true);
  expect(sent("PATCH /api/posts/1")).toBe(1);
});

test("a 403 on something never read doesn't ask me", async () => {
  await signedIn();
  on("PATCH /api/posts/9", problem(403));
  await expect(s.heldRequest("PATCH", "/api/posts/9", { json: {} })).rejects.toMatchObject({ status: 403 });
  expect(sent("GET /api/auth/me")).toBe(1); // only signedIn's
});

test("another user signing in after the dialog, before the resend: dropped, not sent", async () => {
  await signedIn();
  on("PATCH /api/posts/1", problem(401));
  on("GET /api/auth/me", problem(401));
  const held = s.heldRequest("PATCH", "/api/posts/1", { json: {} });
  await vi.waitFor(() => expect(s.session.expired).toBe(true));
  on("POST /api/auth/login", json(200, { user: ann }));
  on("GET /api/auth/me", json(200, ann), json(200, bob), json(200, bob));
  expect(await s.reSignIn("ann@example.com", "pw")).toBe("same");
  await expect(held).rejects.toMatchObject({ status: 401 });
  expect(sent("PATCH /api/posts/1")).toBe(1);
  expect(s.session.switched).toBe(true);
});

test("signing in or out tells the other tabs, which ask me at once", async () => {
  await signedIn();
  const other = new FakeChannel("tachyon-session");
  const heard = vi.fn();
  other.onmessage = heard;
  on("POST /api/auth/logout", () => new Response(null, { status: 204 }));
  await s.signOut();
  expect(heard).toHaveBeenCalledOnce();
  // And a message from another tab makes this one ask.
  on("GET /api/auth/me", json(200, bob), json(200, bob));
  other.postMessage("changed");
  await vi.waitFor(() => expect(s.session.switched).toBe(true));
});

test("a schemas message from another tab shows the model-changed banner", async () => {
  await signedIn();
  const other = new FakeChannel("tachyon-session");
  const heard = vi.fn();
  other.onmessage = heard;
  s.announceSchemas();
  expect(heard.mock.calls[0][0].data).toBe("schemas");
  expect(s.session.modelChanged).toBe(false);
  other.postMessage("schemas");
  expect(s.session.modelChanged).toBe(true);
  expect(sent("GET /api/auth/me")).toBe(1);
});

test("a sign-in message still only checks who is signed in", async () => {
  await signedIn();
  const other = new FakeChannel("tachyon-session");
  on("GET /api/auth/me", json(200, ann));
  other.postMessage("changed");
  await vi.waitFor(() => expect(sent("GET /api/auth/me")).toBe(2));
  expect(s.session.modelChanged).toBe(false);
});

const editorAbilities = { content: "all", schemas: false, users: false };
async function signedInWithAbilities() {
  on("GET /api/auth/me", json(200, { ...ann, role: "editor", abilities: editorAbilities }));
  on("GET /api/access", json(200, access));
  on("GET /api/admin/collections", json(200, { docs: [posts] }));
  expect(await s.loadSession()).toBe("ok");
}
async function checkMe() {
  const watch = await import("#lib/api/watch.ts");
  await watch.checkMe();
}
const reload = (me: object) => {
  on("GET /api/auth/me", json(200, me), json(200, me)); // the check's, then the reload's
  on("GET /api/access", json(200, access));
  on("GET /api/admin/collections", json(200, { docs: [posts] }));
};

test("a role change under the same id reloads access and says the new role", async () => {
  await signedInWithAbilities();
  reload({ ...ann, role: "content_lead", abilities: editorAbilities });
  await checkMe();
  await vi.waitFor(() => expect(s.session.accessNotice).toEqual({ role: "Content lead" }));
  expect(sent("GET /api/access")).toBe(2);
  expect(s.session.me?.role).toBe("content_lead");
});

test("the role banner names the role as the roles list does", async () => {
  await signedInWithAbilities();
  on("GET /api/admin/roles", json(200, { docs: [{ slug: "content_lead", name: "Content team lead", builtin: false, abilities: editorAbilities }] }));
  reload({ ...ann, role: "content_lead", abilities: editorAbilities });
  await checkMe();
  await vi.waitFor(() => expect(s.session.accessNotice).toEqual({ role: "Content team lead" }));
});

test("an abilities change under the same role says so", async () => {
  await signedInWithAbilities();
  reload({ ...ann, role: "editor", abilities: { ...editorAbilities, users: true } });
  await checkMe();
  await vi.waitFor(() => expect(s.session.accessNotice).toBe("abilities"));
  expect(sent("GET /api/access")).toBe(2);
  expect(s.session.me?.abilities).toEqual({ ...editorAbilities, users: true });
});

test("the same role and abilities change nothing", async () => {
  await signedInWithAbilities();
  on("GET /api/auth/me", json(200, { ...ann, role: "editor", abilities: { ...editorAbilities } }));
  await checkMe();
  await new Promise((r) => setTimeout(r, 0)); // room for a wrong refresh to start
  expect(sent("GET /api/auth/me")).toBe(2);
  expect(sent("GET /api/access")).toBe(1);
  expect(s.session.accessNotice).toBeNull();
});

test("a new email or name under the same id follows, with no reload and no notice", async () => {
  await signedInWithAbilities();
  on("GET /api/auth/me", json(200, { ...ann, email: "ann@new.example", name: "Ann Lee", role: "editor", abilities: editorAbilities }));
  await checkMe();
  expect(s.session.me?.email).toBe("ann@new.example");
  expect(s.session.me?.name).toBe("Ann Lee");
  expect(s.session.me?.abilities).toEqual(editorAbilities);
  await new Promise((r) => setTimeout(r, 0)); // room for a wrong refresh to start
  expect(sent("GET /api/access")).toBe(1);
  expect(s.session.accessNotice).toBeNull();
});

test("an access reload that ends after a newer me answer keeps that answer's email", async () => {
  await signedInWithAbilities();
  const editor = { ...ann, role: "editor", abilities: editorAbilities };
  const slow = later(json(200, access));
  on("GET /api/auth/me", json(200, editor)); // the reload's, read first: the old email
  on("GET /api/access", slow.route);
  on("GET /api/admin/collections", json(200, { docs: [posts] }));
  const reloading = s.refreshAccess();
  await vi.waitFor(() => expect(sent("GET /api/access")).toBe(2));
  on("GET /api/auth/me", json(200, { ...editor, email: "ann@new.example", name: "Ann Lee" }));
  await checkMe(); // newer, and the same role: the email follows at once
  expect(s.session.me?.email).toBe("ann@new.example");
  slow.release();
  await reloading;
  expect(s.session.me?.email).toBe("ann@new.example");
  expect(s.session.me?.name).toBe("Ann Lee");
});

test("a role change found by a re-sign-in reloads access before the held write goes", async () => {
  await signedInWithAbilities();
  on("PATCH /api/posts/1", problem(401), json(200, { id: "1" }));
  on("GET /api/auth/me", problem(401));
  const held = s.heldRequest("PATCH", "/api/posts/1", { json: {} });
  await vi.waitFor(() => expect(s.session.expired).toBe(true));
  on("POST /api/auth/login", json(200, { user: ann }));
  reload({ ...ann, role: "author", abilities: { ...editorAbilities, content: "own" } }); // the dialog's me, then the resend's
  expect(await s.reSignIn("ann@example.com", "pw")).toBe("same");
  expect(s.session.accessNotice).toEqual({ role: "Author" });
  expect(sent("GET /api/access")).toBe(2);
  await expect(held).resolves.toEqual({ id: "1" });
  expect(sent("GET /api/access")).toBe(2);
});

test("a 401 in refreshAccess opens re-sign-in and keeps the role and access", async () => {
  await signedInWithAbilities();
  on("GET /api/auth/me", json(200, { ...ann, role: "author", abilities: editorAbilities }), problem(401));
  await checkMe();
  await vi.waitFor(() => expect(s.session.expired).toBe(true));
  expect(s.session.me?.role).toBe("editor");
  expect(s.session.access).toEqual(access);
  expect(sent("GET /api/access")).toBe(1);
  expect(s.session.accessNotice).toBeNull();
});

test("a re-sign-in whose access reload fails keeps the old role, so the next check retries", async () => {
  await signedInWithAbilities();
  on("PATCH /api/posts/1", problem(401), json(200, { id: "1" }));
  on("GET /api/auth/me", problem(401));
  const held = s.heldRequest("PATCH", "/api/posts/1", { json: {} });
  await vi.waitFor(() => expect(s.session.expired).toBe(true));
  const author = { ...ann, role: "author", abilities: editorAbilities };
  on("POST /api/auth/login", json(200, { user: ann }));
  on("GET /api/auth/me", json(200, author)); // the dialog's
  on("GET /api/access", problem(500));
  on("GET /api/admin/collections", json(200, { docs: [posts] }));
  reload(author); // the resend's check, then the retry's reload
  expect(await s.reSignIn("ann@example.com", "pw")).toBe("same");
  expect(s.session.me?.role).toBe("editor");
  expect(s.session.accessNotice).toBeNull();
  await expect(held).resolves.toEqual({ id: "1" });
  await vi.waitFor(() => expect(s.session.accessNotice).toEqual({ role: "Author" }));
  expect(sent("GET /api/access")).toBe(3);
});

/** A route whose answer waits until `release` is called. */
function later(route: Route) {
  let release!: () => void;
  const ready = new Promise<void>((r) => (release = r));
  return { route: ((init: RequestInit) => ready.then(() => route(init))) as unknown as Route, release };
}

test("two refreshAccess calls at once: the older answer can't land last", async () => {
  await signedInWithAbilities();
  const slow = later(json(200, { ...ann, role: "author", abilities: editorAbilities }));
  on("GET /api/auth/me", slow.route, json(200, { ...ann, role: "viewer", abilities: editorAbilities }));
  on("GET /api/access", json(200, access), json(200, access));
  on("GET /api/admin/collections", json(200, { docs: [posts] }), json(200, { docs: [posts] }));
  const older = s.refreshAccess();
  await s.refreshAccess();
  slow.release();
  await older;
  expect(s.session.me?.role).toBe("viewer");
  expect(s.session.accessNotice).toEqual({ role: "Viewer" });
  expect(sent("GET /api/access")).toBe(2);
});

test("an access reload that ends after the tab switched accounts applies nothing", async () => {
  await signedInWithAbilities();
  const slow = later(json(200, access));
  on("GET /api/auth/me", json(200, { ...ann, role: "author", abilities: editorAbilities }));
  on("GET /api/access", slow.route);
  on("GET /api/admin/collections", json(200, { docs: [posts] }));
  const pending = s.refreshAccess();
  await vi.waitFor(() => expect(sent("GET /api/access")).toBe(2));
  on("GET /api/auth/me", json(200, bob));
  await checkMe();
  expect(s.session.switched).toBe(true);
  slow.release();
  await pending;
  expect(s.session.me?.role).toBe("editor");
  expect(s.session.accessNotice).toBeNull();
});

test("refreshAccess that finds another account signed in switches the tab away", async () => {
  await signedInWithAbilities();
  on("GET /api/auth/me", json(200, bob));
  await s.refreshAccess();
  expect(s.session.switched).toBe(true);
  expect(s.session.otherUser).toBe("Bob");
  expect(sent("GET /api/access")).toBe(1);
  const { request } = await import("#lib/api/client.ts");
  await expect(request("PATCH", "/api/posts/1", { json: {} })).rejects.toMatchObject({ status: 401 });
});

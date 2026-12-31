// @vitest-environment jsdom
// D9: the edit screen takes the lock before it reads the document [B8], and says who holds it.
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { beforeNavigate, goto } from "$app/navigation";
import { listHref } from "#lib/nav.ts";
import { lockHeaders } from "#lib/locks/lock.ts";
import { type Access, reSignIn, session, type SchemaEntry, signOut } from "#lib/session.svelte.ts";
import { ApiError } from "#lib/api/errors.ts";
import { sendFile } from "#lib/media/upload.ts";
import Edit from "./Edit.svelte";

vi.mock("$app/state", () => ({ page: { state: {}, params: {}, url: new URL("https://cms.test/admin/collections/articles/a1/") } }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));
// The file panel's two writes as plain buttons; Replace file's multipart send is watched.
vi.mock("#lib/media/FilePanel.svelte", async () => ({ default: (await import("#lib/edit/fixtures/FilePanelStub.svelte")).default }));
vi.mock("#lib/media/upload.ts", async (actual) => ({ ...(await actual<typeof import("#lib/media/upload.ts")>()), sendFile: vi.fn() }));
// Each lock's path when it's stopped, so a move to another document can be seen to end the last.
const stopped = vi.hoisted(() => [] as string[]);
vi.mock("#lib/locks/lock.ts", async (load) => {
  const real = await load<typeof import("#lib/locks/lock.ts")>();
  return {
    ...real,
    createLock: (o: Parameters<typeof real.createLock>[0]) => {
      const l = real.createLock(o);
      const stop = l.stop;
      l.stop = () => {
        stopped.push(o.path);
        stop();
      };
      return l;
    },
  };
});

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
const problem = (status: number, body: object) => new Response(JSON.stringify({ status, title: "Locked", ...body }), { status, headers: { "content-type": "application/problem+json" } });
const fieldAnswers = { title: { read: true, create: true, update: true }, name: { read: true, create: true, update: true } };
const full = { read: true, create: true, update: true, delete: true, publish: true, fields: fieldAnswers } as unknown as Access["collections"][string];
const access: Access = { collections: { articles: full, users: full }, globals: {}, schemas: false, users: true };
const articles = (lockDocuments?: false | { duration: number }, versions?: Record<string, unknown>): SchemaEntry => ({
  id: "articles",
  schemaVersion: 1,
  builtin: false,
  dataOnly: [],
  schema: { slug: "articles", labels: { singular: "Article", plural: "Articles" }, admin: { useAsTitle: "title" }, lockDocuments, versions, fields: [{ name: "title", type: "text" }] },
});
const users: SchemaEntry = { id: "users", schemaVersion: 1, builtin: true, dataOnly: [], schema: { slug: "users", admin: { useAsTitle: "name" }, fields: [{ name: "name", type: "text" }] } };
const ann = { id: "u1", email: "ann@example.com", role: "admin", name: "Ann" };

const minutesAgo = (n: number) => new Date(Date.now() - n * 60_000).toISOString();
const locked = (lockedBy: { id: string; name: string | null }) => () =>
  problem(409, { code: "locked", detail: "Someone is editing this document.", lockedBy, since: minutesAgo(20), lastActive: minutesAgo(3) });
// What a plain take answers; a takeover always holds.
let take: () => Response = () => answer({ lockToken: "tcl_a", until: "2026-12-25T12:05:00Z" });
// What a take carrying a token (a renew, or a re-take after a lapse) answers.
let renew: () => Response = () => answer({ lockToken: "tcl_a", until: "2026-12-25T12:05:00Z" });
// What a PATCH of the document answers.
let patch: () => Response = () => answer({ id: "a1", title, updatedAt: "2026-12-01T00:05:00.000Z" });
// The stored title, read by each GET of the document.
let title = "Spring sale";
// The stored status, for a drafts collection.
let status = "draft";
// A write ("METHOD /suffix", "" for the document itself) the server refuses with 423.
let refuse = "";
// Each GET of the document's access fails while set.
let accessFails = false;
// The session has ended: every call answers 401 until a sign-in.
let signedOut = false;
// What a renew waits on before it answers, when set.
let renewGate: Promise<void> | null = null;

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const path = new URL(url, "https://cms.test").pathname;
  if (path === "/api/auth/login") {
    signedOut = false;
    return answer({ user: ann });
  }
  if (signedOut) return problem(401, { title: "Signed out" });
  if (path === "/api/auth/me") return answer(ann);
  const doc = /^\/api\/articles\/(a[12])(\/lock|\/access|\/schedule|\/publish|\/unpublish)?$/.exec(path);
  if (doc && refuse === `${init?.method ?? "GET"} ${doc[2] ?? ""}`) return problem(423, { code: "locked", detail: "Someone is editing this document.", lockedBy: { id: "u2", name: "Ana" } });
  if (init?.method === "POST" && doc?.[2] === "/publish") return answer({ id: doc[1], title, status: "published", updatedAt: "2026-12-01T00:06:00.000Z" });
  if (init?.method === "POST" && doc?.[2] === "/unpublish") return answer({ id: doc[1], title, status: "draft", updatedAt: "2026-12-01T00:06:00.000Z" });
  if (init?.method === "PUT" && doc?.[2] === "/schedule") return new Response(init.body as string, { headers: { "content-type": "application/json" } });
  if (init?.method === "POST" && doc?.[2] === "/lock") {
    const body = JSON.parse(String(init.body ?? "{}"));
    if (body.lockToken && renewGate) await renewGate;
    return body.takeOver ? answer({ lockToken: "tcl_b", until: "2026-12-25T12:05:00Z" }) : body.lockToken ? renew() : take();
  }
  if (init?.method === "DELETE" && doc?.[2] === "/lock") return new Response(null, { status: 204 });
  if (init?.method === "PATCH" && doc && !doc[2]) return patch();
  if (doc?.[2] === "/schedule") return answer({ publishAt: null, unpublishAt: null });
  if (doc?.[2] === "/access" && accessFails) return problem(500, { title: "Server error" });
  if (doc?.[2] === "/access") return answer({ update: true, delete: true, publish: true, fields: fieldAnswers });
  if (doc && !doc[2]) return answer({ id: doc[1], title: doc[1] === "a2" ? "Winter sale" : title, status, updatedAt: "2026-12-01T00:00:00.000Z" });
  if (path === "/api/users/u2/access") return answer({ update: true, delete: true, fields: fieldAnswers });
  if (path === "/api/users/u2") return answer({ id: "u2", name: "Bob", email: "bob@example.com", role: "author", updatedAt: "2026-12-01T00:00:00.000Z" });
  if (path === "/api/users/u1/access") return answer({ update: true, delete: true, fields: fieldAnswers });
  if (path === "/api/users/u1") return answer({ id: "u1", name: "Ann", email: "ann@example.com", role: "admin", updatedAt: "2026-12-01T00:00:00.000Z" });
  if (path === "/api/admin/roles") return answer({ docs: [] });
  if (path === "/api/globals/site/lock" && init?.method === "POST") return take();
  if (path === "/api/globals/site/access") return answer({ update: true, fields: fieldAnswers });
  if (path === "/api/globals/site") return answer({ title: "My site", updatedAt: "2026-12-01T00:00:00.000Z" });
  if (path === "/api/auth/logout") return problem(403, { code: "origin", detail: "cross-site" });
  throw new Error(`unexpected ${init?.method ?? "GET"} ${url}`);
});

// jsdom has no modal dialogs.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true;
};
HTMLDialogElement.prototype.close = function () {
  this.open = false;
};

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
  Object.assign(session, { me: ann, access, schemas: [articles(), users] });
});
afterEach(() => {
  cleanup();
  fetchMock.mockClear();
  take = () => answer({ lockToken: "tcl_a", until: "2026-12-25T12:05:00Z" });
  renew = () => answer({ lockToken: "tcl_a", until: "2026-12-25T12:05:00Z" });
  patch = () => answer({ id: "a1", title, updatedAt: "2026-12-01T00:05:00.000Z" });
  title = "Spring sale";
  status = "draft";
  refuse = "";
  accessFails = false;
  signedOut = false;
  renewGate = null;
  vi.mocked(sendFile).mockReset();
  vi.useRealTimers();
  stopped.length = 0;
  vi.mocked(goto).mockClear();
  vi.unstubAllGlobals();
});

const calls = () => fetchMock.mock.calls.map(([u, init]) => `${init?.method ?? "GET"} ${new URL(u, "https://cms.test").pathname}`);
const lockPosts = () => fetchMock.mock.calls.filter(([u, init]) => init?.method === "POST" && String(u).endsWith("/lock"));
const titleBox = () => screen.findByRole("textbox", { name: "Title" }) as Promise<HTMLInputElement>;
const open = () => render(Edit, { mode: "edit", slug: "articles", id: "a1" });

test("the lock is taken before the document is read", async () => {
  open();
  await titleBox();
  const c = calls();
  expect(c.indexOf("POST /api/articles/a1/lock")).toBeGreaterThanOrEqual(0);
  expect(c.indexOf("POST /api/articles/a1/lock")).toBeLessThan(c.indexOf("GET /api/articles/a1"));
  const read = fetchMock.mock.calls.map(([u]) => new URL(u, "https://cms.test")).find((u) => u.pathname === "/api/articles/a1");
  expect(read?.searchParams.get("depth")).toBe("1");
});

test("held: the form is editable as before", async () => {
  open();
  expect((await titleBox()).readOnly).toBe(false);
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("locked: read only with the dialog naming who and when", async () => {
  take = locked({ id: "u2", name: "Ana" });
  open();
  const dialog = await screen.findByRole("dialog", { name: "Ana is editing this article." });
  expect(dialog.textContent).toContain("Last active 3m ago.");
  expect((await titleBox()).readOnly).toBe(true);
});

test("Go back goes to the list; View only leaves a banner with Take over", async () => {
  take = locked({ id: "u2", name: "Ana" });
  open();
  await fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Go back" }));
  expect(goto).toHaveBeenCalledWith(listHref("articles"));
  cleanup();
  open();
  await fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "View only" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.getByText("Ana is editing. You're viewing only.")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Take over" })).toBeTruthy();
  expect((await titleBox()).readOnly).toBe(true);
});

test("Take over takes, reloads, then edits", async () => {
  take = locked({ id: "u2", name: "Ana" });
  open();
  await titleBox();
  const dialog = await screen.findByRole("dialog");
  title = "Their last save";
  fetchMock.mockClear();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Take over" }));
  await vi.waitFor(async () => expect((await titleBox()).readOnly).toBe(false));
  expect((await titleBox()).value).toBe("Their last save");
  expect(JSON.parse(String(lockPosts()[0][1]!.body))).toEqual({ takeOver: true });
  const c = calls();
  expect(c.indexOf("POST /api/articles/a1/lock")).toBeLessThan(c.indexOf("GET /api/articles/a1"));
  // A full read again: what the caller may do is asked afresh with the document.
  expect(c).toContain("GET /api/articles/a1/access");
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.queryByText(/You're viewing only/)).toBeNull();
});

test("the banner's Take over does the same", async () => {
  take = locked({ id: "u2", name: null });
  open();
  await fireEvent.click(within(await screen.findByRole("dialog", { name: "Someone is editing this article." })).getByRole("button", { name: "View only" }));
  await fireEvent.click(screen.getByRole("button", { name: "Take over" }));
  await vi.waitFor(async () => expect((await titleBox()).readOnly).toBe(false));
  expect(screen.queryByText(/You're viewing only/)).toBeNull();
});

test("your other tab: Edit here takes over silently", async () => {
  take = locked({ id: "u1", name: "Ann" });
  open();
  const dialog = await screen.findByRole("dialog", { name: "You're editing this in another tab." });
  await fireEvent.click(within(dialog).getByRole("button", { name: "Edit here" }));
  await vi.waitFor(async () => expect((await titleBox()).readOnly).toBe(false));
  expect(JSON.parse(String(lockPosts().at(-1)![1]!.body))).toEqual({ takeOver: true });
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("no lock on users, Your account, Add new or locking off", async () => {
  render(Edit, { mode: "edit", slug: "users", id: "u2" });
  await screen.findByRole("textbox", { name: "Name" });
  cleanup();
  render(Edit, { mode: "edit", slug: "users", id: "u1", account: true });
  await screen.findByRole("textbox", { name: "Name" });
  cleanup();
  render(Edit, { mode: "create", slug: "articles" });
  await titleBox();
  cleanup();
  session.schemas = [articles(false), users];
  open();
  expect((await titleBox()).readOnly).toBe(false);
  expect(lockPosts()).toEqual([]);
});

test("no update right: no lock and no dialog", async () => {
  session.access = { ...access, collections: { ...access.collections, articles: { read: true } } };
  take = locked({ id: "u2", name: "Ana" });
  open();
  await titleBox();
  expect(lockPosts()).toEqual([]);
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("someone else's lock: the publish box says who is editing, not the access wording", async () => {
  take = locked({ id: "u2", name: "Ana" });
  open();
  await screen.findByRole("dialog");
  expect(await screen.findByText("Ana is editing this.")).toBeTruthy();
  expect(screen.queryByText("You can view this article but not change it.")).toBeNull();
  cleanup();
  take = locked({ id: "u2", name: null });
  open();
  expect(await screen.findByText("Someone is editing this.")).toBeTruthy();
});

test("a take that fails outright: editable, a status says so, and the next activity takes again", async () => {
  take = () => problem(500, { title: "Server error" });
  open();
  const box = await titleBox();
  expect(box.readOnly).toBe(false);
  const said = "Couldn't check whether someone else is editing this.";
  await vi.waitFor(() => expect(screen.getAllByRole("status").some((s) => s.textContent?.includes(said))).toBe(true));
  expect(lockPosts()).toHaveLength(1);
  take = () => answer({ lockToken: "tcl_a", until: "2026-12-25T12:05:00Z" });
  await fireEvent.input(box, { target: { value: "Spring sale!" } });
  await vi.waitFor(() => expect(screen.queryByText(said)).toBeNull());
  expect(lockPosts()).toHaveLength(2);
  expect(box.readOnly).toBe(false);
});

test("moving to another document stops the last lock and takes the next before reading it", async () => {
  const { rerender } = open();
  await titleBox();
  fetchMock.mockClear();
  await rerender({ mode: "edit", slug: "articles", id: "a2" });
  await vi.waitFor(async () => expect((await titleBox()).value).toBe("Winter sale"));
  expect(stopped).toEqual(["/api/articles/a1"]);
  const c = calls();
  expect(c.indexOf("POST /api/articles/a2/lock")).toBeGreaterThanOrEqual(0);
  expect(c.indexOf("POST /api/articles/a2/lock")).toBeLessThan(c.indexOf("GET /api/articles/a2"));
  expect(c.filter((x) => x.includes("/a1"))).toEqual([]);
});

test("Take over and View only leave focus on the title", async () => {
  take = locked({ id: "u2", name: "Ana" });
  open();
  await fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "View only" }));
  await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1 })));
  (document.activeElement as HTMLElement).blur();
  await fireEvent.click(screen.getByRole("button", { name: "Take over" }));
  await vi.waitFor(async () => expect((await titleBox()).readOnly).toBe(false));
  await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1 })));
});

test("the publish box never shows the access wording while the dialog's code loads", async () => {
  take = locked({ id: "u2", name: "Ana" });
  open();
  await titleBox();
  expect(screen.queryByText("You can view this article but not change it.")).toBeNull();
  await screen.findByRole("dialog");
  expect(screen.queryByText("You can view this article but not change it.")).toBeNull();
});

const lockTaken = (takenBy: { id: string; name: string | null }) => () => problem(409, { code: "lock_taken", detail: "Someone took over.", takenBy });
const refused423 = (lockedBy: { id: string; name: string | null } | null) => () => problem(423, { code: "locked", detail: "Someone is editing this document.", lockedBy });
// The tab coming back into view takes again with its token: a renew.
const renewNow = () => fireEvent(document, new Event("visibilitychange"));
const patches = () => calls().filter((c) => c === "PATCH /api/articles/a1");
const since = (iso: string) => new RegExp(`Your changes since ${new Intl.DateTimeFormat("en", { dateStyle: "medium" }).format(Date.parse(iso)).replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}`);

test("a renew answering lock_taken: read only, autosave stops, the banner names who", async () => {
  session.schemas = [articles(undefined, { drafts: { autosave: { interval: 30 } } }), users];
  renew = lockTaken({ id: "u2", name: "Ana" });
  // Timers the test can move past the autosave's interval; real time still runs for the waits.
  vi.useFakeTimers({ shouldAdvanceTime: true });
  open();
  const box = await titleBox();
  await fireEvent.input(box, { target: { value: "Spring sale!" } });
  await renewNow();
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("Ana took over editing. Your changes since");
  expect(alert.textContent).toContain("weren't saved.");
  expect(box.readOnly).toBe(true);
  expect(box.value).toBe("Spring sale!");
  await vi.advanceTimersByTimeAsync(10 * 30);
  expect(patches()).toEqual([]);
});

test("your own other tab taking over says so", async () => {
  renew = lockTaken({ id: "u1", name: "Ann" });
  open();
  await titleBox();
  await renewNow();
  expect((await screen.findByRole("alert")).textContent).toContain("You took over in another tab.");
});

test("a save answering 423 does the same and keeps the typing", async () => {
  patch = refused423({ id: "u2", name: "Ana" });
  open();
  const box = await titleBox();
  await fireEvent.input(box, { target: { value: "Spring sale!" } });
  await fireEvent.click(screen.getByRole("button", { name: "Save" }));
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("Ana took over editing.");
  // Nothing saved yet: the time is when it was opened.
  expect(alert.textContent).toMatch(since(new Date().toISOString()));
  expect(screen.queryByText("Someone is editing this document.")).toBeNull();
  expect(box.readOnly).toBe(true);
  expect(box.value).toBe("Spring sale!");
  expect(patches()).toHaveLength(1);
  const sent = fetchMock.mock.calls.find(([, init]) => init?.method === "PATCH")![1]!;
  expect([new Headers(sent.headers).get("tachyon-if-not-locked"), new Headers(sent.headers).get("tachyon-lock-token")]).toEqual(["true", "tcl_a"]);
  cleanup();
  // Without a name to give, it's Someone.
  open();
  const again = await titleBox();
  patch = refused423(null);
  await fireEvent.input(again, { target: { value: "Spring sale!" } });
  await fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect((await screen.findByRole("alert")).textContent).toContain("Someone took over editing.");
});

test("Copy my changes puts label: value lines on the clipboard", async () => {
  const writeText = vi.fn<(text: string) => Promise<void>>(async () => {});
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
  renew = lockTaken({ id: "u2", name: "Ana" });
  open();
  await fireEvent.input(await titleBox(), { target: { value: "Spring sale!" } });
  await renewNow();
  await fireEvent.click(within(await screen.findByRole("alert")).getByRole("button", { name: "Copy my changes" }));
  expect(writeText).toHaveBeenCalledWith("Title: Spring sale!");
});

test("Take back confirms, takes over and reloads", async () => {
  renew = lockTaken({ id: "u2", name: "Ana" });
  open();
  await fireEvent.input(await titleBox(), { target: { value: "Spring sale!" } });
  await renewNow();
  await fireEvent.click(within(await screen.findByRole("alert")).getByRole("button", { name: "Take back" }));
  const dialog = screen.getByRole("dialog", { name: "Taking back replaces your unsaved changes with Ana's last save." });
  title = "Ana's save";
  fetchMock.mockClear();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Take back" }));
  await vi.waitFor(async () => expect((await titleBox()).value).toBe("Ana's save"));
  expect((await titleBox()).readOnly).toBe(false);
  expect(JSON.parse(String(lockPosts()[0][1]!.body))).toEqual({ takeOver: true });
  const c = calls();
  expect(c.indexOf("POST /api/articles/a1/lock")).toBeLessThan(c.indexOf("GET /api/articles/a1"));
  expect(c).toContain("GET /api/articles/a1/access");
  expect(screen.queryByText(/took over editing/)).toBeNull();
});

test("a re-take after a lapse that finds someone says they're editing now", async () => {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"], shouldAdvanceTime: true });
  session.schemas = [articles({ duration: 60 }), users];
  open();
  const box = await titleBox();
  await vi.advanceTimersByTimeAsync(61_000);
  renew = locked({ id: "u2", name: "Ana" });
  await fireEvent.keyDown(box, { key: "a" });
  expect((await screen.findByRole("alert")).textContent).toContain("Ana is editing now. Your changes since");
  expect(box.readOnly).toBe(true);
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("a full duration idle lapses quietly and the next key re-takes", async () => {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"], shouldAdvanceTime: true });
  session.schemas = [articles({ duration: 60 }), users];
  open();
  const box = await titleBox();
  await vi.advanceTimersByTimeAsync(61_000);
  expect(screen.queryByRole("alert")).toBeNull();
  expect(lockPosts()).toHaveLength(1);
  await fireEvent.keyDown(box, { key: "a" });
  await vi.waitFor(() => expect(lockPosts()).toHaveLength(2));
  expect(JSON.parse(String(lockPosts()[1][1]!.body))).toEqual({ lockToken: "tcl_a" });
  expect(screen.queryByRole("alert")).toBeNull();
  expect(box.readOnly).toBe(false);
});

test("Reload the saved version reads the document afresh, access and all", async () => {
  vi.stubGlobal("confirm", () => true);
  patch = () => problem(409, { code: "stale", title: "Changed", detail: "Changed since." });
  open();
  const box = await titleBox();
  await fireEvent.input(box, { target: { value: "Mine" } });
  title = "Theirs";
  fetchMock.mockClear();
  await fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Reload the saved version" }));
  await vi.waitFor(async () => expect((await titleBox()).value).toBe("Theirs"));
  expect(calls()).toContain("GET /api/articles/a1/access");
});

const pickTime = async (group: string | RegExp) => {
  const g = screen.getByRole("group", { name: group });
  await fireEvent.input(g.querySelector('input[type="date"]')!, { target: { value: "2030-12-06" } });
  await fireEvent.input(g.querySelector('input[type="time"]')!, { target: { value: "09:00" } });
};
const press = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const both = (init: RequestInit | undefined) => [new Headers(init?.headers).get("tachyon-if-not-locked"), new Headers(init?.headers).get("tachyon-lock-token")];
const drafts = { drafts: true };

test.each<[string, string, Record<string, unknown> | undefined, () => Promise<unknown>]>([
  ["an autosave", "PATCH ", { drafts: { autosave: { interval: 30 } } }, async () => fireEvent.input(await titleBox(), { target: { value: "Spring sale!" } })],
  ["Publish", "POST /publish", drafts, () => press("Publish")],
  ["Unpublish", "POST /unpublish", drafts, async () => {
    vi.stubGlobal("confirm", () => true);
    await press("Unpublish");
  }],
  ["Schedule", "PUT /schedule", drafts, async () => {
    await press("Edit publish time");
    await pickTime("Publish on");
    await press("Schedule");
  }],
  ["Publish's unpublish time", "PUT /schedule", drafts, async () => {
    await press("Edit publish time");
    await pickTime(/^Unpublish on\s\(optional\)$/);
    await press("Publish");
  }],
  ["Move to Trash", "DELETE ", undefined, () => press("Move to Trash")],
  ["Edit image", "PATCH ", undefined, () => press("Stub edit")],
])("a 423 from %s shows the banner, not a problem, and the write carried the lock", async (_, write, versions, act) => {
  if (write === "POST /unpublish") status = "published";
  const upload = _ === "Edit image";
  session.schemas = [articles(undefined, versions), users];
  if (upload) (session.schemas[0].schema as { upload?: unknown }).upload = { mimeTypes: ["image/*"] };
  refuse = write;
  open();
  await titleBox();
  await act();
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("Ana took over editing.");
  expect(screen.queryByText(/Someone is editing this document/)).toBeNull();
  const [method, suffix] = write.split(" ");
  const sent = fetchMock.mock.calls.find(([u, init]) => (init?.method ?? "GET") === method && new URL(u, "https://cms.test").pathname === `/api/articles/a1${suffix}`);
  expect(both(sent?.[1])).toEqual(["true", "tcl_a"]);
});

test("a 423 from Replace file shows the banner, not a problem, and the send carried the lock", async () => {
  session.schemas = [articles(), users];
  (session.schemas[0].schema as { upload?: unknown }).upload = { mimeTypes: ["image/*"] };
  let headers: Record<string, string> | undefined;
  vi.mocked(sendFile).mockImplementation(async (_s, _f, _d, o) => {
    headers = await o.headers?.();
    throw new ApiError({ status: 423, title: "Locked", code: "locked", detail: "Someone is editing this document.", extra: { lockedBy: { id: "u2", name: "Ana" } } });
  });
  open();
  await titleBox();
  await press("Stub replace");
  expect((await screen.findByRole("alert")).textContent).toContain("Ana took over editing.");
  expect(screen.queryByText(/Someone is editing this document/)).toBeNull();
  expect(headers).toMatchObject({ "tachyon-if-not-locked": "true", "tachyon-lock-token": "tcl_a" });
});

test("a Take back whose read fails: the banner goes, as this tab holds the lock, and the load error shows", async () => {
  renew = lockTaken({ id: "u2", name: "Ana" });
  open();
  await fireEvent.input(await titleBox(), { target: { value: "Spring sale!" } });
  await renewNow();
  await fireEvent.click(within(await screen.findByRole("alert")).getByRole("button", { name: "Take back" }));
  accessFails = true;
  await fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Take back" }));
  await vi.waitFor(() => expect(screen.queryByText(/took over editing/)).toBeNull());
  expect(lockPosts().at(-1)![1]!.body).toBe(JSON.stringify({ takeOver: true }));
  expect(screen.getByRole("alert").textContent).toContain("Server error");
});

test("Reload the saved version whose read fails still shows theirs, so autosave doesn't meet the stale answer again", async () => {
  vi.stubGlobal("confirm", () => true);
  patch = () => problem(409, { code: "stale", title: "Changed", detail: "Changed since." });
  open();
  const box = await titleBox();
  await fireEvent.input(box, { target: { value: "Mine" } });
  title = "Theirs";
  accessFails = true;
  await fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Reload the saved version" }));
  await vi.waitFor(async () => expect((await titleBox()).value).toBe("Theirs"));
  expect((screen.getByRole("button", { name: "Save" }) as HTMLButtonElement).disabled).toBe(true);
});

test("a re-take after a lapse that finds your own other tab says you're editing there", async () => {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"], shouldAdvanceTime: true });
  session.schemas = [articles({ duration: 60 }), users];
  open();
  const box = await titleBox();
  await vi.advanceTimersByTimeAsync(61_000);
  renew = locked({ id: "u1", name: "Ann" });
  await fireEvent.keyDown(box, { key: "a" });
  expect((await screen.findByRole("alert")).textContent).toContain("You're editing this in another tab.");
});

const here = new URL("https://cms.test/admin/collections/articles/a1/");
// The leave guard, as SvelteKit would call it on a navigation from this document.
const navigate = (nav: { type: string; to: URL | null; willUnload?: boolean; shallow?: boolean; complete?: Promise<void> }) => {
  const cancel = vi.fn();
  vi.mocked(beforeNavigate).mock.calls.at(-1)![0]({ shallow: false, willUnload: false, complete: Promise.resolve(), ...nav, from: { url: here }, to: nav.to && { url: nav.to }, cancel } as never);
  return cancel;
};
const releases = () => fetchMock.mock.calls.filter(([u, init]) => init?.method === "DELETE" && String(u).endsWith("/lock")).map(([, init]) => [new Headers(init!.headers).get("tachyon-lock-token"), init!.keepalive]);

test("leaving for another screen releases the lock at once, with its token", async () => {
  open();
  await titleBox();
  expect(navigate({ type: "link", to: new URL("https://cms.test/admin/collections/articles/") })).not.toHaveBeenCalled();
  expect(releases()).toEqual([["tcl_a", false]]);
  // Given up: a second leave has no token left to release.
  navigate({ type: "link", to: new URL("https://cms.test/admin/") });
  expect(releases()).toHaveLength(1);
});

test("a reload, a shallow move or a link to this same document keeps the lock; pagehide releases with keepalive", async () => {
  open();
  await titleBox();
  navigate({ type: "leave", to: null, willUnload: true });
  navigate({ type: "link", to: here });
  navigate({ type: "goto", to: here, shallow: true });
  expect(releases()).toEqual([]);
  await fireEvent(window, new Event("pagehide"));
  expect(releases()).toEqual([["tcl_a", true]]);
});

test("a leave the editor cancels at the confirm keeps the lock", async () => {
  open();
  await fireEvent.input(await titleBox(), { target: { value: "Spring sale!" } });
  vi.stubGlobal("confirm", () => false);
  expect(navigate({ type: "link", to: new URL("https://cms.test/admin/") })).toHaveBeenCalled();
  expect(releases()).toEqual([]);
  vi.stubGlobal("confirm", () => true);
  navigate({ type: "link", to: new URL("https://cms.test/admin/") });
  expect(releases()).toEqual([["tcl_a", false]]);
});

test("back from the back/forward cache takes the lock again, and asks if someone has it", async () => {
  open();
  await titleBox();
  await fireEvent(window, new Event("pagehide"));
  fetchMock.mockClear();
  take = locked({ id: "u2", name: "Ana" });
  await fireEvent(window, Object.assign(new Event("pageshow"), { persisted: true }));
  expect(lockPosts()).toHaveLength(1);
  expect(JSON.parse(String(lockPosts()[0][1]!.body))).toEqual({});
  await screen.findByRole("dialog", { name: "Ana is editing this article." });
  expect((await titleBox()).readOnly).toBe(true);
});

test("a leave another hook cancels after the release takes the lock again; one overtaken by the next doesn't", async () => {
  open();
  await titleBox();
  fetchMock.mockClear();
  // As SvelteKit rejects the navigation's `complete` (and leaves its rejection handled).
  const rejected = (m: string) => {
    const p = Promise.reject(new Error(m));
    p.catch(() => {});
    return p;
  };
  const aborted = rejected("navigation aborted");
  navigate({ type: "link", to: new URL("https://cms.test/admin/"), complete: aborted });
  // Its rejection was handled when the navigation was, long before the release was seen.
  await vi.waitFor(() => expect(releases()).toHaveLength(1));
  expect(lockPosts()).toHaveLength(0);
  const cancelled = rejected("navigation cancelled");
  take = () => answer({ lockToken: "tcl_c", until: "2026-12-25T12:05:00Z" });
  // The release above emptied the token: this one only waits on its navigation.
  navigate({ type: "link", to: new URL("https://cms.test/admin/"), complete: cancelled });
  await vi.waitFor(() => expect(lockPosts()).toHaveLength(1));
  expect(JSON.parse(String(lockPosts()[0][1]!.body))).toEqual({});
  expect((await titleBox()).readOnly).toBe(false);
});

test("a sign-out that fails after the release takes the lock again", async () => {
  open();
  await titleBox();
  vi.stubGlobal("location", { ...window.location, replace: vi.fn() });
  fetchMock.mockClear();
  await expect(signOut()).rejects.toMatchObject({ status: 403 });
  await vi.waitFor(() => expect(lockPosts()).toHaveLength(1));
  expect(calls().slice(0, 2)).toEqual(["DELETE /api/articles/a1/lock", "POST /api/auth/logout"]);
  expect((await titleBox()).readOnly).toBe(false);
});

test("back from the back/forward cache holding the lock reads the document again, unless there's typing", async () => {
  open();
  await titleBox();
  await fireEvent(window, new Event("pagehide"));
  fetchMock.mockClear();
  title = "Their save while away";
  await fireEvent(window, Object.assign(new Event("pageshow"), { persisted: true }));
  await vi.waitFor(async () => expect((await titleBox()).value).toBe("Their save while away"));
  const c = calls();
  expect(c.indexOf("POST /api/articles/a1/lock")).toBeLessThan(c.indexOf("GET /api/articles/a1"));
  cleanup();
  title = "Spring sale";
  open();
  await fireEvent.input(await titleBox(), { target: { value: "Spring sale!" } });
  await fireEvent(window, new Event("pagehide"));
  fetchMock.mockClear();
  title = "Their save while away";
  await fireEvent(window, Object.assign(new Event("pageshow"), { persisted: true }));
  // The take has answered and holds; a reread would be sent in the turn that follows.
  await vi.waitFor(async () => expect((await lockHeaders()())["tachyon-lock-token"]).toBe("tcl_a"));
  expect(calls()).not.toContain("GET /api/articles/a1");
  expect((await titleBox()).value).toBe("Spring sale!");
});

test("a View only tab gave nothing up: a cancelled leave or a failed sign-out takes nothing", async () => {
  take = locked({ id: "u2", name: "Ana" });
  open();
  await fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "View only" }));
  vi.stubGlobal("location", { ...window.location, replace: vi.fn() });
  fetchMock.mockClear();
  const cancelled = Promise.reject(new Error("navigation cancelled"));
  cancelled.catch(() => {});
  navigate({ type: "link", to: new URL("https://cms.test/admin/"), complete: cancelled });
  // The cancelled leave's handler and the sign-out's re-take have both run once it rejects.
  await expect(signOut()).rejects.toMatchObject({ status: 403 });
  expect(lockPosts()).toHaveLength(0);
  expect(screen.getByText("Ana is editing. You're viewing only.")).toBeTruthy();
});

test("a global locks at /api/globals/{slug}/lock, names itself, and Go back goes to the dashboard", async () => {
  const site: SchemaEntry = { id: "site", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "site", kind: "global", labels: { singular: "Site Settings", plural: "Site Settings" }, fields: [{ name: "title", type: "text" }] } };
  session.schemas = [articles(), users, site];
  session.access = { ...access, globals: { site: full } };
  take = locked({ id: "u2", name: "Ana" });
  render(Edit, { mode: "edit", global: true, slug: "site" });
  const dialog = await screen.findByRole("dialog", { name: "Ana is editing Site Settings." });
  const c = calls();
  expect(c.indexOf("POST /api/globals/site/lock")).toBeGreaterThanOrEqual(0);
  expect(c.indexOf("POST /api/globals/site/lock")).toBeLessThan(c.indexOf("GET /api/globals/site"));
  await fireEvent.click(within(dialog).getByRole("button", { name: "Go back" }));
  expect(goto).toHaveBeenCalledWith("/admin/");
  // No update right on the global: no lock at all.
  cleanup();
  fetchMock.mockClear();
  session.access = { ...access, globals: { site: { ...full, update: false } as unknown as Access["collections"][string] } };
  render(Edit, { mode: "edit", global: true, slug: "site" });
  await titleBox();
  expect(lockPosts()).toEqual([]);
});

test("a save held over a re-sign-in waits for the renew held beside it, and goes with its new token", async () => {
  // Signed back in after the lock's duration: the renew finds the row gone and takes afresh.
  vi.useFakeTimers({ shouldAdvanceTime: true });
  open();
  const box = await titleBox();
  await fireEvent.input(box, { target: { value: "Spring sale!" } });
  signedOut = true;
  await renewNow();
  await fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await vi.waitFor(() => expect(session.expired).toBe(true));
  // The save waits behind the held renew rather than send a token that may be about to change.
  expect(patches()).toEqual([]);
  let answerRenew = () => {};
  renewGate = new Promise((r) => (answerRenew = r));
  renew = () => answer({ lockToken: "tcl_n", until: "2026-12-25T12:15:00Z" });
  vi.setSystemTime(Date.now() + 400_000);
  fetchMock.mockClear();
  await reSignIn(ann.email, "pw");
  // Both are sent again at once; the renew hasn't answered, so the save waits for it.
  await vi.waitFor(() => expect(lockPosts()).toHaveLength(1));
  await vi.waitFor(() => expect(calls().filter((c) => c === "GET /api/auth/me").length).toBeGreaterThanOrEqual(2));
  expect(patches()).toEqual([]);
  answerRenew();
  await vi.waitFor(() => expect(patches()).toHaveLength(1));
  const sent = fetchMock.mock.calls.find(([, init]) => init?.method === "PATCH")![1]!;
  expect(new Headers(sent.headers).get("tachyon-lock-token")).toBe("tcl_n");
  await vi.waitFor(() => expect(screen.getByText("Saved.")).toBeTruthy());
  expect(screen.queryByRole("alert")).toBeNull();
  expect(box.readOnly).toBe(false);
});

test("a save held first, then a renew held beside it: after the re-sign-in the save waits for the renew's new token", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  open();
  const box = await titleBox();
  await fireEvent.input(box, { target: { value: "Spring sale!" } });
  signedOut = true;
  // The save goes first, with nothing on its way to wait for, and is held.
  await fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await vi.waitFor(() => expect(session.expired).toBe(true));
  expect(patches()).toHaveLength(1);
  // Then the renew is held too.
  await renewNow();
  await vi.waitFor(() => expect(lockPosts().filter(([, init]) => JSON.parse(String(init!.body)).lockToken)).toHaveLength(1));
  // Held only once its 401 has asked `me` and heard nobody: a sign-in before then would
  // read that 401 as some other refusal.
  await vi.waitFor(() => expect(calls().slice(calls().lastIndexOf("POST /api/articles/a1/lock"))).toContain("GET /api/auth/me"));
  let answerRenew = () => {};
  renewGate = new Promise((r) => (answerRenew = r));
  renew = () => answer({ lockToken: "tcl_n", until: "2026-12-25T12:15:00Z" });
  vi.setSystemTime(Date.now() + 400_000);
  fetchMock.mockClear();
  await reSignIn(ann.email, "pw");
  await vi.waitFor(() => expect(lockPosts()).toHaveLength(1));
  await vi.waitFor(() => expect(calls().filter((c) => c === "GET /api/auth/me").length).toBeGreaterThanOrEqual(2));
  expect(patches()).toEqual([]);
  answerRenew();
  await vi.waitFor(() => expect(patches()).toHaveLength(1));
  const sent = fetchMock.mock.calls.find(([, init]) => init?.method === "PATCH")![1]!;
  expect(new Headers(sent.headers).get("tachyon-lock-token")).toBe("tcl_n");
  await vi.waitFor(() => expect(screen.getByText("Saved.")).toBeTruthy());
  expect(screen.queryByRole("alert")).toBeNull();
  expect(box.readOnly).toBe(false);
});

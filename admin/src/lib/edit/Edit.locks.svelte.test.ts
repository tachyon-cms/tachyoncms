// @vitest-environment jsdom
// D9: the edit screen takes the lock before it reads the document [B8], and says who holds it.
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { goto } from "$app/navigation";
import { listHref } from "#lib/nav.ts";
import { type Access, session, type SchemaEntry } from "#lib/session.svelte.ts";
import Edit from "./Edit.svelte";

vi.mock("$app/state", () => ({ page: { state: {}, params: {}, url: new URL("https://cms.test/admin/collections/articles/a1/") } }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));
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
const full = { read: true, create: true, update: true, delete: true, fields: fieldAnswers } as unknown as Access["collections"][string];
const access: Access = { collections: { articles: full, users: full }, globals: {}, schemas: false, users: true };
const articles = (lockDocuments?: false): SchemaEntry => ({
  id: "articles",
  schemaVersion: 1,
  builtin: false,
  dataOnly: [],
  schema: { slug: "articles", labels: { singular: "Article", plural: "Articles" }, admin: { useAsTitle: "title" }, lockDocuments, fields: [{ name: "title", type: "text" }] },
});
const users: SchemaEntry = { id: "users", schemaVersion: 1, builtin: true, dataOnly: [], schema: { slug: "users", admin: { useAsTitle: "name" }, fields: [{ name: "name", type: "text" }] } };
const ann = { id: "u1", email: "ann@example.com", role: "admin", name: "Ann" };

const minutesAgo = (n: number) => new Date(Date.now() - n * 60_000).toISOString();
const locked = (lockedBy: { id: string; name: string | null }) => () =>
  problem(409, { code: "locked", detail: "Someone is editing this document.", lockedBy, since: minutesAgo(20), lastActive: minutesAgo(3) });
// What a plain take answers; a takeover always holds.
let take: () => Response = () => answer({ lockToken: "tcl_a", until: "2026-12-25T12:05:00Z" });
// The stored title, read by each GET of the document.
let title = "Spring sale";

const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
  const path = new URL(url, "https://cms.test").pathname;
  const doc = /^\/api\/articles\/(a[12])(\/lock|\/access)?$/.exec(path);
  if (init?.method === "POST" && doc?.[2] === "/lock")
    return JSON.parse(String(init.body ?? "{}")).takeOver ? answer({ lockToken: "tcl_b", until: "2026-12-25T12:05:00Z" }) : take();
  if (doc?.[2] === "/access") return answer({ update: true, delete: true, fields: fieldAnswers });
  if (doc && !doc[2]) return answer({ id: doc[1], title: doc[1] === "a2" ? "Winter sale" : title, updatedAt: "2026-12-01T00:00:00.000Z" });
  if (path === "/api/users/u2/access") return answer({ update: true, delete: true, fields: fieldAnswers });
  if (path === "/api/users/u2") return answer({ id: "u2", name: "Bob", email: "bob@example.com", role: "author", updatedAt: "2026-12-01T00:00:00.000Z" });
  if (path === "/api/users/u1/access") return answer({ update: true, delete: true, fields: fieldAnswers });
  if (path === "/api/users/u1") return answer({ id: "u1", name: "Ann", email: "ann@example.com", role: "admin", updatedAt: "2026-12-01T00:00:00.000Z" });
  if (path === "/api/admin/roles") return answer({ docs: [] });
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
  title = "Spring sale";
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

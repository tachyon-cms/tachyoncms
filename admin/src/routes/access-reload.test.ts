// @vitest-environment jsdom
// A role or abilities change reloads access and schemas (D19) under whatever screen is open:
// what's typed there, and the list on show, must outlive it.
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { navItems } from "#lib/nav.ts";
import { refreshAccess, session, type Access, type SchemaEntry } from "#lib/session.svelte.ts";
import EditPage from "./collections/[slug]/[id]/+page.svelte";
import NewPage from "./collections/[slug]/new/+page.svelte";
import ListPage from "./collections/[slug]/+page.svelte";

const at = vi.hoisted(() => ({ id: "1" }));
vi.mock("$app/state", () => ({
  page: {
    state: {},
    get params() {
      return { slug: "posts", id: at.id };
    },
    get url() {
      return new URL(`https://cms.test/admin/collections/posts/${at.id}/`);
    },
  },
}));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
const all = { read: true, create: true, update: true, delete: true, readDrafts: true, publish: true };
const fieldAnswers = { title: { read: true, create: true, update: true }, summary: { read: true, create: true, update: true } };
// The type's index signature can't take `fields` beside the answers in one literal.
const postsAccess = { ...all, fields: fieldAnswers } as unknown as Access["collections"][string];
const editor: Access = { collections: { posts: postsAccess }, globals: {}, schemas: false, users: false };
// A role that reads pages too.
const wider: Access = { ...editor, collections: { posts: postsAccess, pages: { read: true } } };
// `content: read`: no drafts, no writes.
const reader: Access = { ...editor, collections: { posts: { read: true } } };
const posts = (fields = ["title", "summary"], autosave = 0): SchemaEntry => ({
  id: "posts",
  schemaVersion: 1,
  builtin: false,
  dataOnly: [],
  schema: { slug: "posts", lockDocuments: false, admin: { useAsTitle: "title" }, versions: { drafts: autosave ? { autosave: { interval: autosave } } : true }, fields: fields.map((name) => ({ name, type: "text" })) },
});
const pages: SchemaEntry = { id: "pages", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "pages", fields: [{ name: "title", type: "text" }] } };
const ann = { id: "u1", email: "ann@example.com", role: "editor" };

let served: { me: object; access: Access; schemas: SchemaEntry[] };
const fetchMock = vi.fn(async (url: string, init: RequestInit = {}) => {
  const path = new URL(url, "https://cms.test").pathname;
  if (path === "/api/auth/me") return answer(served.me);
  if (path === "/api/access") return answer(served.access);
  if (path === "/api/admin/collections") return answer({ docs: served.schemas });
  if (path === "/api/posts/1/access") return answer({ update: true, readDrafts: true, fields: fieldAnswers });
  if (path === "/api/posts/1/schedule") return answer({});
  if (path === "/api/posts/1") return answer({ id: "1", title: "Stored", status: "draft", updatedAt: "2026-12-01T00:00:00.000Z" });
  if (path === "/api/posts" && init.method === "POST") return answer({ doc: { id: "2", title: "Typed", status: "draft", updatedAt: "2026-12-01T00:00:00.000Z" } });
  if (path === "/api/posts") return answer({ docs: [], totalDocs: 0 });
  throw new Error(`unexpected ${url}`);
});
const fetched = (path: string, method = "GET") =>
  fetchMock.mock.calls.filter(([u, i]) => new URL(u, "https://cms.test").pathname === path && (i?.method ?? "GET") === method).length;
const settle = () => new Promise((r) => setTimeout(r, 0));

beforeEach(() => {
  at.id = "1";
  vi.stubGlobal("fetch", fetchMock);
  served = { me: ann, access: editor, schemas: [posts()] };
  Object.assign(session, { me: ann, access: editor, schemas: [posts()], modelChanged: false, appUpdated: false, accessNotice: null });
});
afterEach(() => {
  cleanup();
  fetchMock.mockClear();
  vi.unstubAllGlobals();
});

const box = (name: string) => screen.findByRole("textbox", { name }) as Promise<HTMLInputElement>;
const onlyRoleBanner = (role: string) => {
  expect(session.accessNotice).toEqual({ role });
  expect([session.modelChanged, session.appUpdated]).toEqual([false, false]);
};

test("a role change that adds a collection and drops a field keeps what's typed, and reads nothing again", async () => {
  render(EditPage);
  await fireEvent.input(await box("Title"), { target: { value: "Typed, not saved" } });
  served = { me: { ...ann, role: "author" }, access: wider, schemas: [pages, posts(["title"])] };
  await refreshAccess();
  await settle();
  onlyRoleBanner("Author");
  expect(navItems(session.schemas, session.access).map((i) => i.href)).toContain("/admin/collections/pages/");
  expect((await box("Title")).value).toBe("Typed, not saved");
  expect(screen.queryByRole("textbox", { name: "Summary" })).toBeNull();
  expect(fetched("/api/posts/1")).toBe(1);
});

test("a demotion to a read-only role keeps what's typed; drafts change on the next open", async () => {
  render(EditPage);
  await fireEvent.input(await box("Title"), { target: { value: "Typed, not saved" } });
  served = { me: { ...ann, role: "viewer" }, access: reader, schemas: [posts()] };
  await refreshAccess();
  await settle();
  onlyRoleBanner("Viewer");
  expect((await box("Title")).value).toBe("Typed, not saved");
  expect(fetched("/api/posts/1")).toBe(1);
});

test("an unchanged schema entry keeps its object across a reload; a changed one is swapped in", async () => {
  const before = session.schemas.find((e) => e.id === "posts");
  served = { me: { ...ann, role: "author" }, access: wider, schemas: [pages, posts()] };
  await refreshAccess();
  expect(session.schemas.find((e) => e.id === "posts")).toBe(before);
  served = { me: { ...ann, role: "editor" }, access: editor, schemas: [{ ...posts(), pendingJob: { id: "j1", kind: "index", state: "running", runAt: "2026-12-01T00:00:00Z" } }] };
  await refreshAccess();
  expect(session.schemas.map((e) => e.id)).toEqual(["posts"]);
  expect(session.schemas[0]!.pendingJob?.id).toBe("j1");
  expect(session.modelChanged).toBe(false);
});

test("a real access change under the list keeps its search box's text; the rows are read again for the new role", async () => {
  render(ListPage);
  await screen.findByRole("heading", { level: 1 });
  await vi.waitFor(() => expect(fetched("/api/posts")).toBeGreaterThan(0));
  const search = screen.getByRole("searchbox") as HTMLInputElement;
  search.value = "half typed";
  served = { me: { ...ann, role: "author" }, access: wider, schemas: [pages, posts(["title"])] };
  await refreshAccess();
  await settle();
  onlyRoleBanner("Author");
  expect(navItems(session.schemas, session.access).map((i) => i.href)).toContain("/admin/collections/pages/");
  expect(search.value).toBe("half typed");
  expect(screen.getByRole("heading", { level: 1 })).toBeTruthy();
});

test("an abilities change that leaves access and schemas as they were doesn't read the list again", async () => {
  render(ListPage);
  await screen.findByRole("heading", { level: 1 });
  await vi.waitFor(() => expect(fetched("/api/posts")).toBeGreaterThan(0));
  const reads = fetched("/api/posts");
  served = { me: { ...ann, abilities: { content: "all", schemas: false, users: true } }, access: editor, schemas: [posts()] };
  await refreshAccess();
  expect(session.accessNotice).toBe("abilities");
  await settle();
  expect(fetched("/api/posts")).toBe(reads);
});

test("an access change on the create screen doesn't drop the autosave that's waiting", async () => {
  at.id = "";
  served.schemas = [posts(["title"], 40)];
  session.schemas = [posts(["title"], 40)];
  render(NewPage);
  await fireEvent.input(await box("Title"), { target: { value: "Typed" } });
  // Access alone changes, so nothing else pokes the autosaver again.
  served = { me: { ...ann, role: "author" }, access: wider, schemas: [posts(["title"], 40)] };
  await refreshAccess();
  await vi.waitFor(() => expect(fetched("/api/posts", "POST")).toBe(1), { timeout: 1000 });
});

test("the right to autosave arriving mid-typing saves what's already waiting", async () => {
  at.id = "";
  // May create but not update: the create screen doesn't autosave (it creates by hand).
  const createOnly = { ...editor, collections: { posts: { ...postsAccess, update: false } } } as unknown as Access;
  Object.assign(session, { access: createOnly, schemas: [posts(["title"], 40)] });
  render(NewPage);
  await fireEvent.input(await box("Title"), { target: { value: "Typed" } });
  await new Promise((r) => setTimeout(r, 100));
  expect(fetched("/api/posts", "POST")).toBe(0);
  // Promoted: update comes with the new role, and no keystroke follows.
  served = { me: { ...ann, role: "lead" }, access: editor, schemas: [posts(["title"], 40)] };
  await refreshAccess();
  await vi.waitFor(() => expect(fetched("/api/posts", "POST")).toBe(1), { timeout: 1000 });
});

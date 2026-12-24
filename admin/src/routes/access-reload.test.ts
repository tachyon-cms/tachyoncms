// @vitest-environment jsdom
// A role or abilities change reloads access (D19) under whatever screen is open: what's typed
// there, and the list on show, must outlive it.
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { refreshAccess, session, type Access, type SchemaEntry } from "#lib/session.svelte.ts";
import EditPage from "./collections/[slug]/[id]/+page.svelte";
import ListPage from "./collections/[slug]/+page.svelte";

vi.mock("$app/state", () => ({
  page: {
    state: {},
    params: { slug: "posts", id: "1" },
    url: new URL("https://cms.test/admin/collections/posts/1/"),
  },
}));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
const all = { read: true, create: true, update: true, delete: true, readDrafts: true };
const access = (pages: boolean): Access => ({ collections: { posts: all, pages: { ...all, read: pages } }, globals: {}, schemas: false, users: false });
const schemas = (): SchemaEntry[] => [{ id: "posts", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "posts", versions: { drafts: true }, fields: [{ name: "title", type: "text" }] } }];
const ann = { id: "u1", email: "ann@example.com", role: "editor" };

let served: { me: object; access: Access; schemas: SchemaEntry[] };
const fetchMock = vi.fn(async (url: string) => {
  const path = new URL(url, "https://cms.test").pathname;
  if (path === "/api/auth/me") return answer(served.me);
  if (path === "/api/access") return answer(served.access);
  if (path === "/api/admin/collections") return answer({ docs: served.schemas });
  if (path === "/api/posts/1/access") return answer({ update: true, fields: { title: { read: true, create: true, update: true } } });
  if (path === "/api/posts/1/schedule") return answer({});
  if (path === "/api/posts/1") return answer({ id: "1", title: "Stored", status: "draft", updatedAt: "2026-12-01T00:00:00.000Z" });
  if (path === "/api/posts") return answer({ docs: [], totalDocs: 0 });
  throw new Error(`unexpected ${url}`);
});
const fetched = (path: string) => fetchMock.mock.calls.filter(([u]) => new URL(u, "https://cms.test").pathname === path).length;

beforeEach(() => {
  vi.stubGlobal("fetch", fetchMock);
  served = { me: ann, access: access(true), schemas: schemas() };
  Object.assign(session, { me: ann, access: access(true), schemas: schemas(), modelChanged: false, accessNotice: null });
});
afterEach(() => {
  cleanup();
  fetchMock.mockClear();
  vi.unstubAllGlobals();
});

const title = () => screen.findByRole("textbox", { name: "Title" }) as Promise<HTMLInputElement>;

test("a role change under an open edit screen keeps what's typed, and reads nothing again", async () => {
  render(EditPage);
  await fireEvent.input(await title(), { target: { value: "Typed, not saved" } });
  served = { me: { ...ann, role: "author" }, access: access(false), schemas: schemas() };
  await refreshAccess();
  expect(session.accessNotice).toEqual({ role: "Author" });
  await new Promise((r) => setTimeout(r, 0)); // room for a wrong reload to start
  expect((await title()).value).toBe("Typed, not saved");
  expect(fetched("/api/posts/1")).toBe(1);
});

test("schemas that changed meanwhile aren't swapped under the form: the reload banner says so", async () => {
  render(EditPage);
  await fireEvent.input(await title(), { target: { value: "Typed, not saved" } });
  const before = session.schemas;
  served = { me: { ...ann, role: "author" }, access: access(true), schemas: [{ ...schemas()[0]!, schemaVersion: 2 }] };
  await refreshAccess();
  expect(session.schemas).toBe(before);
  expect(session.modelChanged).toBe(true);
  expect((await title()).value).toBe("Typed, not saved");
  expect(fetched("/api/posts/1")).toBe(1);
});

test("an abilities change under the list doesn't read the list again", async () => {
  render(ListPage);
  await screen.findByRole("heading", { level: 1 });
  await vi.waitFor(() => expect(fetched("/api/posts")).toBeGreaterThan(0));
  const reads = fetched("/api/posts");
  served = { me: { ...ann, abilities: { content: "all", schemas: false, users: true } }, access: access(true), schemas: schemas() };
  await refreshAccess();
  expect(session.accessNotice).toBe("abilities");
  await new Promise((r) => setTimeout(r, 0));
  expect(fetched("/api/posts")).toBe(reads);
});

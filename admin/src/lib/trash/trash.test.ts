import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session, type Field, type Schema } from "#lib/session.svelte.ts";
import { emptied, emptyTrash, mayTrash, purgeOne, refusals, restoreOne, trashCount } from "./trash";

vi.mock("$app/navigation", () => ({ goto: vi.fn() }));

const fetchMock = vi.fn<typeof fetch>();
const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": status < 300 ? "application/json" : "application/problem+json" } });
const sent = (i: number) => fetchMock.mock.calls[i] as [string, RequestInit];

beforeEach(() => vi.stubGlobal("fetch", fetchMock));
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
  session.access = null;
});

const drafts: Schema = { slug: "posts", versions: { drafts: true }, fields: [] };
const plain: Schema = { slug: "notes", fields: [] };
const as = (rights: Record<string, boolean>) => {
  const entry = { read: true, ...rights };
  session.access = { collections: { posts: entry, notes: entry, users: entry }, globals: {}, schemas: false, users: true };
};

test("who sees the Trash link", () => {
  as({ delete: true, readDrafts: true });
  expect(mayTrash("posts", drafts)).toBe(true);
  expect(mayTrash("users", { slug: "users", fields: [] })).toBe(false);
  as({ delete: true });
  expect(mayTrash("posts", drafts)).toBe(false);
  expect(mayTrash("notes", plain)).toBe(true);
  as({ readDrafts: true });
  expect(mayTrash("posts", drafts)).toBe(false);
});

test("refusals tag the copy and keep an unknown prefix raw", () => {
  const fields: Field[] = [{ name: "title", type: "text" }];
  expect(
    refusals(
      fields,
      [
        { path: "title", message: "the draft: is required" },
        { path: "title", message: "the published copy: is too long" },
        { path: "gone", message: "something else" },
      ],
      [],
    ),
  ).toEqual([
    { label: "Title", known: true, copy: "draft", message: "is required" },
    { label: "Title", known: true, copy: "published", message: "is too long" },
    { label: "gone", known: false, copy: null, message: "something else" },
  ]);
});

test("Empty Trash words", () => {
  expect(emptied(5, 5)).toEqual(["Deleted 5."]);
  expect(emptied(5, 3)).toEqual(["Deleted 3.", "2 changed while emptying and were left."]);
  // More gone than shown (trashed meanwhile) leaves nothing behind to report.
  expect(emptied(2, 4)).toEqual(["Deleted 4."]);
});

test("the trash calls", async () => {
  fetchMock.mockResolvedValueOnce(json({ docs: [], limit: 1, page: 1, hasNextPage: false, totalDocs: 3 }));
  expect(await trashCount("posts")).toBe(3);
  expect(sent(0)[0]).toBe("/api/posts/trash?limit=1&count=true");
  fetchMock.mockResolvedValueOnce(json({ id: "d 1" }));
  expect(await restoreOne("posts", "d 1")).toEqual({ id: "d 1" });
  expect(sent(1)[0]).toBe("/api/posts/trash/d%201/restore");
  expect(sent(1)[1].method).toBe("POST");
  fetchMock.mockResolvedValueOnce(json({ deleted: 2 }));
  expect(await emptyTrash("posts")).toEqual({ deleted: 2 });
  expect(sent(2)).toMatchObject(["/api/posts/trash", { method: "DELETE" }]);
});

test("a purge of something already gone counts as done", async () => {
  fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 }));
  await expect(purgeOne("posts", "a")).resolves.toBeUndefined();
  expect(sent(0)).toMatchObject(["/api/posts/trash/a", { method: "DELETE" }]);
  // A 404 on a path this session read makes the watcher ask `me` too; it says nothing here.
  const answer = (status: number) => async (url: string | URL | Request) => (String(url) === "/api/auth/me" ? json({}) : json({ title: "No" }, status));
  fetchMock.mockImplementation(answer(404));
  await expect(purgeOne("posts", "a")).resolves.toBeUndefined();
  fetchMock.mockImplementation(answer(403));
  await expect(purgeOne("posts", "a")).rejects.toMatchObject({ status: 403 });
});

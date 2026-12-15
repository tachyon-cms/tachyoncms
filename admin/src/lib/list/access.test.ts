import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import { changeable, rowAccess } from "./access.ts";

const fetchMock = vi.fn<typeof fetch>();
const json = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

beforeEach(() => vi.stubGlobal("fetch", fetchMock));
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
  session.access = null;
});

const as = (update: boolean | "conditional") => {
  session.access = { collections: { posts: { read: true, update } }, globals: {}, schemas: false, users: false };
};

test("the rows' own answers come in one request, only where the collection's is conditional", async () => {
  as(true);
  expect((await rowAccess("posts", [{ id: "a" }])).size).toBe(0);
  as(false);
  expect((await rowAccess("posts", [{ id: "a" }])).size).toBe(0);
  as("conditional");
  expect((await rowAccess("posts", [])).size).toBe(0);
  expect(fetchMock).not.toHaveBeenCalled();

  // An Author: their own post, someone else's, and one the server left out.
  fetchMock.mockResolvedValueOnce(json(200, { mine: { update: true }, theirs: { update: false } }));
  const got = await rowAccess("posts", [{ id: "mine" }, { id: "theirs" }, { id: "gone" }]);
  expect(fetchMock.mock.calls.map((c) => c[0])).toEqual(["/api/posts/access?ids=mine,theirs,gone"]);
  expect([changeable(got, "mine"), changeable(got, "theirs"), changeable(got, "gone")]).toEqual([true, false, true]);
  expect(changeable(undefined, "mine")).toBe(true);
});

test("a failed answer leaves every row as it was; an abort ends the read", async () => {
  as("conditional");
  fetchMock.mockResolvedValueOnce(json(500, { title: "Oops" }));
  expect((await rowAccess("posts", [{ id: "a" }])).size).toBe(0);

  const ctl = new AbortController();
  fetchMock.mockImplementation(async () => {
    ctl.abort();
    throw new DOMException("aborted", "AbortError");
  });
  await expect(rowAccess("posts", [{ id: "a" }], ctl.signal)).rejects.toMatchObject({ name: "AbortError" });
});

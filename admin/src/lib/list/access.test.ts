import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import { rowAccess } from "./access.ts";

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

test("each row's own answer is asked for only where the collection's is conditional", async () => {
  as(true);
  expect((await rowAccess("posts", [{ id: "a" }])).size).toBe(0);
  as(false);
  expect((await rowAccess("posts", [{ id: "a" }])).size).toBe(0);
  expect(fetchMock).not.toHaveBeenCalled();

  // An Author: their own post, someone else's, and one whose answer didn't come.
  as("conditional");
  fetchMock.mockImplementation(async (url) => {
    const u = String(url);
    if (u.includes("/mine/")) return json(200, { update: true, delete: true });
    if (u.includes("/theirs/")) return json(200, { update: false, delete: false });
    return json(500, { title: "Oops" });
  });
  const got = await rowAccess("posts", [{ id: "mine" }, { id: "theirs" }, { id: "lost" }]);
  expect(fetchMock.mock.calls.map((c) => c[0]).sort()).toEqual(["/api/posts/lost/access", "/api/posts/mine/access", "/api/posts/theirs/access"]);
  expect(got.get("mine")?.update).toBe(true);
  expect(got.get("theirs")?.update).toBe(false);
  // Unknown is left out: the row links to Edit, as before, and the server judges.
  expect(got.has("lost")).toBe(false);
});

test("an abort ends the reads", async () => {
  as("conditional");
  const ctl = new AbortController();
  fetchMock.mockImplementation(async () => {
    ctl.abort();
    throw new DOMException("aborted", "AbortError");
  });
  await expect(rowAccess("posts", [{ id: "a" }], ctl.signal)).rejects.toMatchObject({ name: "AbortError" });
});

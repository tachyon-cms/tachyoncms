import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import { may, pickable, rowAccess } from "./access.ts";

const fetchMock = vi.fn<typeof fetch>();
const json = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

beforeEach(() => vi.stubGlobal("fetch", fetchMock));
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
  session.access = null;
});

type A = boolean | "conditional";
const as = (update: A, del: A = update, publish: A = false) => {
  session.access = { collections: { posts: { read: true, update, delete: del, publish } }, globals: {}, schemas: false, users: false };
};

test("the rows' own answers come in one request, only where an answer is conditional", async () => {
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
  // An answer that didn't come is a no: the safe side, and the server judges anyway.
  expect(["mine", "theirs", "gone"].map((id) => may("posts", "update", got, id))).toEqual([true, false, false]);

  // Update for everyone, delete by a filter: still asked, for the Trash links.
  as(true, "conditional");
  fetchMock.mockResolvedValueOnce(json(200, {}));
  await rowAccess("posts", [{ id: "a" }]);
  expect(fetchMock).toHaveBeenCalledTimes(2);
});

test("a collection's own yes or no needs no row answer", () => {
  as(false);
  expect(may("posts", "update", undefined, "a")).toBe(false);
  as(true);
  expect(may("posts", "update", new Map([["a", { update: false }]]), "a")).toBe(true);
});

test("a row is pickable when any bulk action on offer may touch it", () => {
  as("conditional", "conditional", "conditional");
  const own = new Map([["a", { update: false, delete: true, publish: false }]]);
  const offer = (trash: boolean, publish: boolean, move: boolean) => ({ trash, publish, move });
  // Can't change it, but may trash it: picked for the Trash.
  expect(pickable("posts", offer(true, true, true), own, "a")).toBe(true);
  expect(pickable("posts", offer(false, true, true), own, "a")).toBe(false);
});

test("a row whose own answer hasn't come may do only what the collection allows outright", () => {
  as("conditional", true);
  expect(may("posts", "update", undefined, "a")).toBe(false);
  expect(may("posts", "update", new Map(), "a")).toBe(false);
  expect(may("posts", "delete", undefined, "a")).toBe(true);
});

test("a failed answer is the caller's to show; an abort ends the read", async () => {
  as("conditional");
  fetchMock.mockResolvedValueOnce(json(500, { title: "Oops" }));
  await expect(rowAccess("posts", [{ id: "a" }])).rejects.toMatchObject({ status: 500 });

  const ctl = new AbortController();
  fetchMock.mockImplementation(async () => {
    ctl.abort();
    throw new DOMException("aborted", "AbortError");
  });
  await expect(rowAccess("posts", [{ id: "a" }], ctl.signal)).rejects.toMatchObject({ name: "AbortError" });
});

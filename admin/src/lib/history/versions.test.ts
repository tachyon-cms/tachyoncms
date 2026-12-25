import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { author } from "./author";
import { before, countVersions, listVersions, restoreVersion, type Version } from "./versions";

vi.mock("$app/navigation", () => ({ goto: vi.fn() }));

const fetchMock = vi.fn<typeof fetch>();
const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
const sent = (i: number) => fetchMock.mock.calls[i] as [string, RequestInit];
const doc = { slug: "pages", id: "d1" };

beforeEach(() => vi.stubGlobal("fetch", fetchMock));
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

const v = (over: Partial<Version>): Version => ({
  id: "v",
  kind: "draft",
  createdAt: "2026-12-24T09:00:00Z",
  createdBy: "u2",
  createdByName: null,
  createdByGone: false,
  ...over,
});

test("author words in D4's order", () => {
  expect(author(v({ createdBy: "me", createdByName: "Ana" }), "me")).toBe("You");
  expect(author(v({ createdByName: "Ana" }), "me")).toBe("Ana");
  expect(author(v({ createdByName: "Ana", createdByGone: true }), "me")).toBe("Ana (deleted)");
  expect(author(v({ createdByName: null, createdByGone: true }), "me")).toBe("A deleted user");
  expect(author(v({ createdBy: null }), "me")).toBe("Someone");
  expect(author(v({ createdByName: null }), "me")).toBe("Someone");
  expect(author(v({ createdByName: "  " }), "me")).toBe("Someone");
  expect(author(v({ createdBy: null }), undefined)).toBe("Someone");
});

test("the version before is the next row, then the next page", () => {
  const [a, b, c] = [v({ id: "a" }), v({ id: "b" }), v({ id: "c" })];
  const page = { docs: [a, b], limit: 20, page: 1, hasNextPage: true };
  expect(before(page, 0)).toBe(b);
  expect(before(page, 1)).toBe("load");
  expect(before(page, 1, [c])).toBe(c);
  expect(before({ ...page, hasNextPage: false }, 1)).toBeNull();
  expect(before(page, 1, [])).toBeNull();
  expect(before(page, 5)).toBe("load");
  expect(before({ ...page, hasNextPage: false }, 5)).toBeNull();
});

test("restore sends Tachyon-If-Not-Locked", async () => {
  fetchMock.mockResolvedValueOnce(json({ id: "d1", title: "Back" }));
  expect(await restoreVersion(doc, "v9")).toEqual({ id: "d1", title: "Back" });
  const [url, init] = sent(0);
  expect(url).toBe("/api/pages/d1/versions/v9/restore");
  expect(init.method).toBe("POST");
  expect(new Headers(init.headers).get("tachyon-if-not-locked")).toBe("true");
});

test("only the first page asks for a count", async () => {
  fetchMock.mockResolvedValueOnce(json({ docs: [], limit: 20, page: 1, hasNextPage: true, totalDocs: 30 }));
  fetchMock.mockResolvedValueOnce(json({ docs: [], limit: 20, page: 2, hasNextPage: false }));
  fetchMock.mockResolvedValueOnce(json({ docs: [], limit: 1, page: 1, hasNextPage: true, totalDocs: 30 }));
  expect((await listVersions(doc, 1)).totalDocs).toBe(30);
  await listVersions({ slug: "site", global: true }, 2);
  expect(await countVersions(doc)).toBe(30);
  const q = (i: number) => new URL(sent(i)[0], "https://cms.example");
  expect(q(0).pathname).toBe("/api/pages/d1/versions");
  expect(Object.fromEntries(q(0).searchParams)).toEqual({ limit: "20", page: "1", count: "true" });
  expect(q(1).pathname).toBe("/api/globals/site/versions");
  expect(Object.fromEntries(q(1).searchParams)).toEqual({ limit: "20", page: "2" });
  expect(Object.fromEntries(q(2).searchParams)).toEqual({ limit: "1", count: "true" });
});

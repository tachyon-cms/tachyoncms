import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { applyStarter, BLOG, ownsNothing } from "./starter.ts";
import type { SchemaEntry } from "#lib/session.svelte.ts";

const fetchMock = vi.fn<typeof fetch>();
const answer = (status: number, body: unknown = {}) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": status < 300 ? "application/json" : "application/problem+json" },
  });

beforeEach(() => vi.stubGlobal("fetch", fetchMock));
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

const entries = [{ slug: "a", fields: [] }, { slug: "b", fields: [] }, { slug: "c", fields: [] }];

test("the Blog starter is media, categories, pages, posts and the site global, in that order", () => {
  expect(BLOG.map((e) => e.slug)).toEqual(["media", "categories", "pages", "posts", "site"]);
});

test("each entry is posted on its own, in order", async () => {
  fetchMock.mockImplementation(async () => answer(201, {}));
  const seen: string[] = [];
  const result = await applyStarter(entries, (slug, state) => seen.push(`${slug}:${state}`));
  expect(result).toEqual({ made: ["a", "b", "c"], skipped: [] });
  expect(fetchMock.mock.calls.map(([url, init]) => `${init?.method} ${url}`)).toEqual(Array(3).fill("POST /api/admin/collections"));
  expect(fetchMock.mock.calls.map(([, init]) => JSON.parse(String(init?.body)).slug)).toEqual(["a", "b", "c"]);
  expect(seen).toEqual(["a:working", "a:made", "b:working", "b:made", "c:working", "c:made"]);
});

test("a 409 is skipped and reported; another error stops", async () => {
  fetchMock
    .mockResolvedValueOnce(answer(409, { title: "Conflict", detail: "collection `a` already exists" }))
    .mockResolvedValueOnce(answer(422, { title: "Invalid", errors: [{ path: "fields.0", message: "bad" }] }))
    .mockResolvedValueOnce(answer(201, {}));
  const seen: string[] = [];
  const result = await applyStarter(entries, (slug, state) => seen.push(`${slug}:${state}`));
  expect(result.made).toEqual([]);
  expect(result.skipped).toEqual(["a"]);
  expect(result.error?.status).toBe(422);
  expect(result.failed).toBe("b");
  // Nothing after the failure is sent.
  expect(fetchMock).toHaveBeenCalledTimes(2);
  expect(seen).toEqual(["a:working", "a:skipped", "b:working", "b:failed"]);
});

test("a second apply skips every entry", async () => {
  fetchMock.mockImplementation(async () => answer(409, { title: "Conflict" }));
  expect(await applyStarter(entries)).toEqual({ made: [], skipped: ["a", "b", "c"] });
});

test("only collections and globals of the install's own count, not built-ins or shared blocks", () => {
  const entry = (slug: string, builtin = false, kind?: "global" | "block") =>
    ({ id: slug, schemaVersion: 1, builtin, dataOnly: [], schema: { slug, kind, fields: [] } }) as SchemaEntry;
  expect(ownsNothing([entry("users", true), entry("folders", true)])).toBe(true);
  expect(ownsNothing([entry("users", true), entry("hero", false, "block")])).toBe(true);
  expect(ownsNothing([entry("users", true), entry("posts")])).toBe(false);
  expect(ownsNothing([entry("site", false, "global")])).toBe(false);
});

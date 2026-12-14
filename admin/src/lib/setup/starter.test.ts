import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { applyStarter, ownsNothing } from "./starter.ts";
import { TEMPLATES } from "./templates.ts";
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
  expect(TEMPLATES[0].entries.map((e) => e.slug)).toEqual(["media", "categories", "pages", "posts", "site"]);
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
    .mockResolvedValueOnce(answer(409, { title: "Conflict", code: "taken", detail: "collection `a` already exists" }))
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
  fetchMock.mockImplementation(async (_url, init) =>
    answer(409, { title: "Conflict", code: "taken", detail: `collection \`${JSON.parse(String(init?.body)).slug}\` already exists` }),
  );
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

const job = (state: string, result?: unknown) => answer(200, { id: "j1", kind: "schema_create", state, result });

test("a queued create (202) is made only once its job is done", async () => {
  fetchMock
    .mockResolvedValueOnce(answer(202, { job: { id: "j1", state: "queued" } }))
    .mockResolvedValueOnce(job("queued"))
    .mockResolvedValueOnce(job("running"))
    .mockResolvedValueOnce(job("done", { status: 201, body: {} }))
    .mockResolvedValueOnce(answer(201, {}));
  const result = await applyStarter(entries.slice(0, 2), undefined, { pollMs: 0 });
  expect(result).toEqual({ made: ["a", "b"], skipped: [] });
  expect(fetchMock.mock.calls.map(([url, init]) => `${init?.method ?? "GET"} ${url}`)).toEqual([
    "POST /api/admin/collections",
    "GET /api/admin/jobs/j1",
    "GET /api/admin/jobs/j1",
    "GET /api/admin/jobs/j1",
    "POST /api/admin/collections",
  ]);
});

test("a queued create whose job fails stops with the job's problem", async () => {
  fetchMock
    .mockResolvedValueOnce(answer(202, { job: { id: "j1", state: "queued" } }))
    .mockResolvedValueOnce(job("failed", { status: 422, problem: { title: "Validation failed", status: 422, detail: "slug is taken" } }));
  const result = await applyStarter(entries, undefined, { pollMs: 0 });
  expect(result.failed).toBe("a");
  expect(result.error?.status).toBe(422);
  expect(result.error?.detail).toBe("slug is taken");
  expect(fetchMock).toHaveBeenCalledTimes(2);
});

test("a queued create still running after the wait stops with a clear error", async () => {
  fetchMock.mockResolvedValueOnce(answer(202, { job: { id: "j1", state: "queued" } })).mockImplementation(async () => job("running"));
  const result = await applyStarter(entries, undefined, { pollMs: 0, polls: 3 });
  expect(result.failed).toBe("a");
  expect(result.error?.detail).toBe("It's still being made in the background (job j1). Reload in a minute, then try again.");
  expect(fetchMock).toHaveBeenCalledTimes(4);
});

test("a 409 that isn't 'already exists' stops with its message", async () => {
  fetchMock.mockResolvedValueOnce(
    answer(409, { title: "Conflict", detail: "a change to `a` is already queued; wait for job 0198" }),
  );
  const result = await applyStarter(entries);
  expect(result.skipped).toEqual([]);
  expect(result.failed).toBe("a");
  expect(result.error?.detail).toBe("a change to `a` is already queued; wait for job 0198");
  expect(fetchMock).toHaveBeenCalledTimes(1);
});

test("an aborted run sends nothing more and reports nothing", async () => {
  const stop = new AbortController();
  fetchMock.mockImplementation(async () => {
    stop.abort();
    return answer(201, {});
  });
  const seen: string[] = [];
  const result = await applyStarter(entries, (slug, state) => seen.push(`${slug}:${state}`), { signal: stop.signal });
  expect(fetchMock).toHaveBeenCalledTimes(1);
  expect(result.aborted).toBe(true);
  expect(seen).toEqual(["a:working"]);
});

test("a queued create whose job is cancelled stops with a problem", async () => {
  fetchMock.mockResolvedValueOnce(answer(202, { job: { id: "j1", state: "queued" } })).mockResolvedValueOnce(job("cancelled"));
  const result = await applyStarter(entries, undefined, { pollMs: 0 });
  expect(result.failed).toBe("a");
  expect(result.error?.title).toBe("The server couldn't finish making it");
  expect(fetchMock).toHaveBeenCalledTimes(2);
});

test("an abort while waiting on a queued create stops the polling", async () => {
  const stop = new AbortController();
  fetchMock.mockResolvedValueOnce(answer(202, { job: { id: "j1", state: "queued" } })).mockImplementation(async () => {
    stop.abort();
    return job("running");
  });
  const seen: string[] = [];
  const result = await applyStarter(entries, (slug, state) => seen.push(`${slug}:${state}`), { signal: stop.signal, pollMs: 0, polls: 50 });
  expect(result.aborted).toBe(true);
  // One poll, then nothing: no more checks and no next entry.
  expect(fetchMock).toHaveBeenCalledTimes(2);
  expect(seen).toEqual(["a:working"]);
});

test("a 409 with code taken skips the entry", async () => {
  fetchMock.mockResolvedValueOnce(answer(409, { title: "Conflict", code: "taken", detail: "collection `posts` already exists" }));
  expect(await applyStarter([{ slug: "posts", fields: [] }])).toEqual({ made: [], skipped: ["posts"] });
});

test("a 409 that isn't taken stops there", async () => {
  fetchMock.mockResolvedValueOnce(answer(409, { title: "Conflict", detail: "collection `posts` already exists" }));
  const result = await applyStarter([{ slug: "posts", fields: [] }]);
  expect(result.skipped).toEqual([]);
  expect(result.failed).toBe("posts");
});

test("a queued create whose job fails as taken is skipped", async () => {
  fetchMock
    .mockResolvedValueOnce(answer(202, { job: { id: "j1", state: "queued" } }))
    .mockResolvedValueOnce(job("failed", { status: 409, problem: { title: "Conflict", status: 409, code: "taken", detail: "collection `posts` already exists" } }));
  const result = await applyStarter([{ slug: "posts", fields: [] }], undefined, { pollMs: 0 });
  expect(result).toEqual({ made: [], skipped: ["posts"] });
});

test("a resumed run sends only what the last one didn't make, and keeps its outcomes", async () => {
  fetchMock.mockImplementation(async () => answer(201, {}));
  const seen: string[] = [];
  const result = await applyStarter(entries, (slug, state) => seen.push(`${slug}:${state}`), {
    // `a` was made by this run's first try, so it isn't a clash.
    existing: [],
    resume: { made: ["a"], skipped: ["b"] },
  });
  expect(result).toEqual({ made: ["a", "c"], skipped: ["b"] });
  expect(fetchMock.mock.calls.map(([, init]) => JSON.parse(String(init?.body)).slug)).toEqual(["c"]);
  expect(seen).toEqual(["a:made", "b:skipped", "c:working", "c:made"]);
});

const taken409 = (slug: string) => answer(409, { title: "Conflict", code: "taken", detail: `collection \`${slug}\` already exists` });

test("with `existing` given, a taken entry mid-apply stops there and reports what was made", async () => {
  fetchMock.mockResolvedValueOnce(answer(201, {})).mockResolvedValueOnce(taken409("b"));
  const result = await applyStarter(entries, undefined, { existing: [] });
  expect(result.made).toEqual(["a"]);
  expect(result.skipped).toEqual([]);
  expect(result.failed).toBe("b");
  expect(result.error?.code).toBe("taken");
  expect(fetchMock).toHaveBeenCalledTimes(2);
});

const stored = (slug: string, schema: object) => answer(200, { id: slug, schemaVersion: 1, builtin: false, dataOnly: [], schema });

test("on resume, the entry whose last try failed and is now taken as sent counts as made", async () => {
  const sent = [{ slug: "a", fields: [] }, { slug: "b", labels: { singular: "B", plural: "Bs" }, fields: [{ name: "t", type: "text" }] }, { slug: "c", fields: [] }];
  fetchMock
    .mockResolvedValueOnce(taken409("b"))
    // What the server stored, with a default it filled in.
    .mockResolvedValueOnce(stored("b", { ...sent[1], admin: { hidden: false } }))
    .mockResolvedValueOnce(answer(201, {}));
  const seen: string[] = [];
  const result = await applyStarter(sent, (slug, state) => seen.push(`${slug}:${state}`), {
    existing: [],
    resume: { made: ["a"], skipped: [], failed: "b" },
  });
  expect(result).toEqual({ made: ["a", "b", "c"], skipped: [] });
  expect(fetchMock.mock.calls.map(([url, init]) => `${init?.method ?? "GET"} ${url}`)).toEqual([
    "POST /api/admin/collections",
    "GET /api/admin/collections/b",
    "POST /api/admin/collections",
  ]);
  expect(seen).toEqual(["a:made", "b:working", "b:made", "c:working", "c:made"]);
});

test("on resume, a taken entry stored differently from the template is reported, not counted", async () => {
  fetchMock.mockResolvedValueOnce(taken409("b")).mockResolvedValueOnce(stored("b", { slug: "b", fields: [{ name: "other", type: "text" }] }));
  const result = await applyStarter(entries, undefined, { existing: [], resume: { made: ["a"], skipped: [], failed: "b" } });
  expect(result.made).toEqual(["a"]);
  expect(result.failed).toBe("b");
  expect(result.error?.code).toBe("taken");
  expect(fetchMock).toHaveBeenCalledTimes(2);
});

test("leaving while the stored schema is read sends and reports nothing more", async () => {
  const stop = new AbortController();
  fetchMock.mockResolvedValueOnce(taken409("b")).mockImplementationOnce(async () => {
    stop.abort();
    throw new DOMException("aborted", "AbortError");
  });
  const seen: string[] = [];
  const result = await applyStarter(entries, (slug, state) => seen.push(`${slug}:${state}`), {
    signal: stop.signal,
    resume: { made: ["a"], skipped: [], failed: "b" },
  });
  expect(result.aborted).toBe(true);
  expect(seen).toEqual(["a:made", "b:working"]);
  expect(fetchMock).toHaveBeenCalledTimes(2);
});

import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ApiError } from "#lib/api/errors.ts";
import { applyChange, createSchema, deletePreview, deleteSchema, previewChange, previewOf, queuedJob, referrersOf, refusalOf, uploadLimits } from "./changes.ts";

const fetchMock = vi.fn<typeof fetch>();
const answer = (body: unknown, status = 200) =>
  new Response(body === undefined ? null : JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const job = { id: "j1", kind: "schema_change", state: "queued", attempts: 0, runAt: "2026-12-08T00:00:00Z", finishedAt: null, result: null };
const schema = { slug: "posts", fields: [{ name: "title", type: "text" }] };
const sent = (i = 0) => {
  const [url, init] = fetchMock.mock.calls[i];
  return { url, method: init?.method, body: init?.body ? JSON.parse(init.body as string) : undefined };
};

beforeEach(() => vi.stubGlobal("fetch", fetchMock));
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

test("preview posts schema, renames and schemaVersion", async () => {
  const preview = { diff: { changes: [] }, documents: 0 };
  fetchMock.mockResolvedValueOnce(answer(preview));
  expect(await previewChange("posts", { schema, renames: { a: "b" }, schemaVersion: 4 })).toEqual({ done: preview });
  expect(sent()).toEqual({ url: "/api/admin/collections/posts/preview", method: "POST", body: { schema, renames: { a: "b" }, schemaVersion: 4 } });
});

test("a 202 is an outcome with the job", async () => {
  fetchMock.mockResolvedValueOnce(answer({ job }, 202));
  expect(await previewChange("posts", { schema, renames: {} })).toEqual({ job });
  fetchMock.mockResolvedValueOnce(answer({ job }, 202));
  expect(await applyChange("posts", { schema, renames: {}, confirm: false })).toEqual({ job });
  fetchMock.mockResolvedValueOnce(answer({ job }, 202));
  expect(await createSchema(schema)).toEqual({ job });
  fetchMock.mockResolvedValueOnce(answer({ job }, 202));
  expect(await deleteSchema("posts", { schemaVersion: 1, confirm: true })).toEqual({ job });
});

test("apply sends confirm only as given", async () => {
  const saved = { collection: { id: "c1", schemaVersion: 5, schema, builtin: false, dataOnly: [] }, preview: { documents: 0 } };
  fetchMock.mockImplementation(async () => answer(saved));
  expect(await applyChange("posts", { schema, renames: {}, confirm: false, schemaVersion: 4 })).toEqual({ done: saved });
  expect(sent()).toMatchObject({ url: "/api/admin/collections/posts", method: "PUT", body: { confirm: false, schemaVersion: 4 } });
  await applyChange("posts", { schema, renames: {}, confirm: true });
  expect(sent(1).body.confirm).toBe(true);
});

test("create posts the schema and answers its entry", async () => {
  const entry = { id: "c1", schemaVersion: 1, schema, builtin: false, dataOnly: [] };
  fetchMock.mockResolvedValueOnce(answer(entry, 201));
  expect(await createSchema(schema)).toEqual({ done: entry });
  expect(sent()).toEqual({ url: "/api/admin/collections", method: "POST", body: schema });
});

test("delete preview is a POST", async () => {
  const counts = { documents: 2, trashed: 0, versions: 1, files: 0, referrers: [], foldersWidened: [], foldersWidenedInTrash: [] };
  fetchMock.mockResolvedValueOnce(answer(counts));
  expect(await deletePreview("products")).toEqual(counts);
  expect(sent()).toMatchObject({ url: "/api/admin/collections/products/delete-preview", method: "POST" });
});

test("delete sends schemaVersion and confirm in the query", async () => {
  fetchMock.mockResolvedValueOnce(answer(undefined, 204));
  expect(await deleteSchema("products", { schemaVersion: 3, confirm: true })).toEqual({ done: null });
  const { url, method } = sent();
  expect(method).toBe("DELETE");
  const u = new URL(url as string, "http://x");
  expect(u.pathname).toBe("/api/admin/collections/products");
  expect(Object.fromEntries(u.searchParams)).toEqual({ confirm: "true", schemaVersion: "3" });
});

test("upload limits are a GET", async () => {
  const limits = { storages: [{ name: "local", local: true }], maxFileSize: 10, maxPixels: 20 };
  fetchMock.mockResolvedValueOnce(answer(limits));
  expect(await uploadLimits()).toEqual(limits);
  expect(sent()).toMatchObject({ url: "/api/admin/uploads", method: "GET" });
});

test("refusalOf reads only the code", () => {
  expect(refusalOf(new ApiError({ status: 409, title: "Conflict", code: "stale" }))).toBe("stale");
  expect(refusalOf(new ApiError({ status: 422, title: "Invalid", code: "duplicates" }))).toBe("duplicates");
  expect(refusalOf(new ApiError({ status: 409, title: "Conflict", detail: "collection `posts` already exists" }))).toBeUndefined();
  expect(refusalOf(new ApiError({ status: 409, title: "Conflict", code: "somethingNew" }))).toBeUndefined();
  expect(refusalOf(new Error("stale"))).toBeUndefined();
});

test("queuedJob reads the job id of a queued refusal", () => {
  expect(queuedJob(new ApiError({ status: 409, title: "Conflict", code: "queued", extra: { job: "j9" } }))).toBe("j9");
  expect(queuedJob(new ApiError({ status: 409, title: "Conflict", code: "confirm", extra: { job: "j9" } }))).toBeUndefined();
  expect(queuedJob(new ApiError({ status: 409, title: "Conflict", code: "queued", extra: { job: 7 } }))).toBeUndefined();
  expect(queuedJob("queued")).toBeUndefined();
});

test("every refusal code maps to itself", () => {
  for (const code of ["confirm", "queued", "taken", "stale", "drafts", "duplicates", "referenced"])
    expect(refusalOf(new ApiError({ status: 409, title: "Conflict", code }))).toBe(code);
});

test("previewOf reads the preview of a confirm refusal only", () => {
  const preview = { documents: 3, trashed: 0, versions: 0, files: 0, referrers: [], foldersWidened: [], foldersWidenedInTrash: [] };
  expect(previewOf(new ApiError({ status: 409, title: "Conflict", code: "confirm", extra: { preview } }))).toEqual(preview);
  expect(previewOf(new ApiError({ status: 409, title: "Conflict", code: "stale", extra: { preview } }))).toBeUndefined();
  expect(previewOf(new ApiError({ status: 409, title: "Conflict", code: "confirm", extra: { preview: "x" } }))).toBeUndefined();
  expect(previewOf(new Error("confirm"))).toBeUndefined();
});

test("referrersOf reads the referrers of a referenced refusal only", () => {
  const referrers = [{ slug: "posts", path: "note" }, { slug: "pages", place: "access.read", message: "m" }];
  expect(referrersOf(new ApiError({ status: 409, title: "Conflict", code: "referenced", extra: { referrers } }))).toEqual(referrers);
  expect(referrersOf(new ApiError({ status: 409, title: "Conflict", code: "confirm", extra: { referrers } }))).toBeUndefined();
  expect(referrersOf(new ApiError({ status: 409, title: "Conflict", code: "referenced", extra: {} }))).toBeUndefined();
});

import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { canonicalJson } from "#lib/form/canonical.ts";
import type { Schema, SchemaEntry } from "#lib/session.svelte.ts";
import type { Preview } from "./changes.ts";
import { createDraft } from "./draft.svelte.ts";
import { ApiError } from "#lib/api/errors.ts";
import { checkSchema } from "./checks.ts";
import { refusalLines } from "./review.ts";
import { Changed, confirmSave, createFlow, freshSchema, review, slugOf, slugProblem, storedAsSent, theirChanges } from "./save.ts";

vi.mock("#lib/session.svelte.ts", async (load) => ({
  ...(await load<object>()),
  loadSession: vi.fn(async () => "ok"),
  announceSchemas: vi.fn(),
}));
const { session, loadSession, announceSchemas } = await import("#lib/session.svelte.ts");

type Route = () => Response | Promise<Response>;
let routes: Record<string, Route[]>;
const fetchMock = vi.fn(async (url: string, init: RequestInit = {}) => {
  const key = `${init.method ?? "GET"} ${url.split("?")[0]}`;
  const next = routes[key]?.shift();
  if (!next) throw new Error(`unexpected ${key}`);
  return next();
});
const json = (status: number, body: unknown) => () =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": status < 300 ? "application/json" : "application/problem+json" } });
const on = (key: string, ...answers: Route[]) => (routes[key] = [...(routes[key] ?? []), ...answers]);
const calls = (key: string) =>
  fetchMock.mock.calls
    .filter(([u, i]) => `${i?.method ?? "GET"} ${u.split("?")[0]}` === key)
    .map(([url, i]) => ({ url, body: i?.body ? JSON.parse(i.body as string) : undefined }));

const posts = (version = 4, extra: object[] = []): SchemaEntry => ({
  id: "c1",
  schemaVersion: version,
  schema: {
    slug: "posts",
    labels: { singular: "Post", plural: "Posts" },
    fields: [{ name: "title", type: "text", label: "Title" }, { name: "excerpt", type: "text", label: "Excerpt" }, ...(extra as never[])],
  },
  builtin: false,
  dataOnly: [],
});
const preview = (p: Partial<Preview> = {}): Preview => ({
  diff: { changes: [] },
  documents: 3,
  invalid: 0,
  examples: [],
  duplicates: [],
  needsConfirmation: false,
  cleared: 0,
  indexes: { create: [], drop: [] },
  pruned: 0,
  holdingFiles: 0,
  holding: {},
  ...p,
});
const world = [posts()];
const PREVIEW = "POST /api/admin/collections/posts/preview";
const PUT = "PUT /api/admin/collections/posts";
const GET = "GET /api/admin/collections/posts";

beforeEach(() => {
  routes = {};
  fetchMock.mockClear();
  vi.stubGlobal("fetch", fetchMock);
  session.modelChanged = false;
  vi.mocked(loadSession).mockClear();
  vi.mocked(announceSchemas).mockClear();
});
afterEach(() => vi.unstubAllGlobals());

test("confirm is sent only when the preview asked", async () => {
  const saved = { collection: posts(5), preview: preview() };
  on(PUT, json(200, saved), json(200, saved));
  await confirmSave(createDraft(posts()), "posts", preview({ needsConfirmation: false }));
  await confirmSave(createDraft(posts()), "posts", preview({ needsConfirmation: true }));
  expect(calls(PUT).map((c) => c.body.confirm)).toEqual([false, true]);
  expect(calls(PUT)[0].body).toMatchObject({ schemaVersion: 4, renames: {} });
});

test("example titles are fetched in one request", async () => {
  const examples = [
    { id: "a1aaaaaaaa", errors: [] },
    { id: "b2bbbbbbbb", errors: [] },
  ];
  on(PREVIEW, json(200, preview({ examples, invalid: 2 })));
  on("GET /api/posts", json(200, { docs: [{ id: "a1aaaaaaaa", title: "Hello world" }] }));
  const out = await review(createDraft(posts()), "posts", { world });
  const [get] = calls("GET /api/posts");
  expect(calls("GET /api/posts")).toHaveLength(1);
  const q = new URL(get.url, "https://x.test").searchParams;
  expect(q.get("where[id][in]")).toBe("a1aaaaaaaa,b2bbbbbbbb");
  expect(q.get("select[title]")).toBe("true");
  expect(q.get("depth")).toBe("0");
  // Posts keep no drafts, and the server refuses `draft` on a type without them.
  expect(q.has("draft")).toBe(false);
  expect("titles" in out && [...out.titles]).toEqual([["a1aaaaaaaa", "Hello world"]]);
});

test("example titles are read from the draft when the stored type keeps drafts", async () => {
  on(PREVIEW, json(200, preview({ examples: [{ id: "a1aaaaaaaa", errors: [] }], invalid: 1 })));
  on("GET /api/posts", json(200, { docs: [{ id: "a1aaaaaaaa", title: "Draft title" }] }));
  const entry = posts();
  entry.schema.versions = { drafts: true };
  const out = await review(createDraft(entry), "posts", { world });
  expect(new URL(calls("GET /api/posts")[0].url, "https://x.test").searchParams.get("draft")).toBe("true");
  expect("titles" in out && out.titles.get("a1aaaaaaaa")).toBe("Draft title");
});

test("a stale answer with an unchanged stored schema retries once silently", async () => {
  on(PREVIEW, json(409, { title: "Conflict", status: 409, code: "stale" }), json(200, preview()));
  on(GET, json(200, posts(6)));
  const draft = createDraft(posts());
  const out = await review(draft, "posts", { world });
  expect("preview" in out).toBe(true);
  expect(calls(PREVIEW).map((c) => c.body.schemaVersion)).toEqual([4, 6]);
  expect(draft.version).toBe(6);
  // A second stale is not retried again.
  on(PREVIEW, json(409, { title: "Conflict", status: 409, code: "stale" }), json(409, { title: "Conflict", status: 409, code: "stale" }));
  on(GET, json(200, posts(7)));
  await expect(review(draft, "posts", { world })).rejects.toMatchObject({ code: "stale" });
});

test("a stale answer with a changed schema hands back theirs and what they changed", async () => {
  const theirs = posts(5, [{ name: "rating", type: "number", label: "Rating" }]);
  theirs.schema.fields.splice(1, 1);
  on(PREVIEW, json(409, { title: "Conflict", status: 409, code: "stale" }));
  on(GET, json(200, theirs));
  const draft = createDraft(posts());
  const e = await review(draft, "posts", { world }).catch((x) => x);
  expect(e).toBeInstanceOf(Changed);
  expect((e as Changed).theirs).toEqual(theirs);
  expect(theirChanges(draft.baseline!, theirs.schema)).toBe("added Rating, removed Excerpt");
});

test("a lost answer to a save is checked against the server", async () => {
  // The change landed: the stored schema is the draft's and one version on.
  const draft = createDraft(posts());
  draft.schema.fields[0].label = "Heading";
  const landed = { ...posts(5), schema: draft.compact() };
  on(PUT, () => Promise.reject(new TypeError("Failed to fetch")));
  on(GET, json(200, landed));
  expect(await confirmSave(draft, "posts", preview())).toEqual(landed);
  expect(draft.dirty).toBe(false);
  // It didn't: the version moved but the schema isn't the draft's.
  const other = createDraft(posts());
  other.schema.fields[0].label = "Heading";
  on(PUT, () => Promise.reject(new TypeError("Failed to fetch")));
  on(GET, json(200, posts(5)));
  await expect(confirmSave(other, "posts", preview())).rejects.toMatchObject({
    status: 0,
    title: "The server didn't answer. Check your connection, then try again.",
  });
  expect(other.dirty).toBe(true);
  expect(other.schema.fields[0].label).toBe("Heading");
  // Nor when it's the same but not one version on.
  on(PUT, () => Promise.reject(new TypeError("Failed to fetch")));
  on(GET, json(200, { ...posts(7), schema: other.compact() }));
  await expect(confirmSave(other, "posts", preview())).rejects.toMatchObject({ status: 0 });
});

test("a content type deleted elsewhere shows the model-changed banner", async () => {
  on(PREVIEW, json(404, { title: "Not Found", status: 404 }));
  const draft = createDraft(posts());
  draft.schema.fields[0].label = "Heading";
  await expect(review(draft, "posts", { world })).rejects.toMatchObject({ status: 404 });
  expect(session.modelChanged).toBe(true);
  expect(calls(PREVIEW)).toHaveLength(1);
  expect(draft.schema.fields[0].label).toBe("Heading");
});

test("saving reloads the session and tells other tabs", async () => {
  const draft = createDraft(posts());
  draft.schema.fields[0].label = "Heading";
  const answer = { ...posts(5), schema: draft.compact() };
  on(PUT, json(200, { collection: answer, preview: preview() }));
  expect(await confirmSave(draft, "posts", preview())).toEqual(answer);
  expect(loadSession).toHaveBeenCalledOnce();
  expect(announceSchemas).toHaveBeenCalledOnce();
  expect(draft.version).toBe(5);
  expect(canonicalJson(draft.baseline)).toBe(canonicalJson(answer.schema));
  expect(draft.dirty).toBe(false);
});

test("client checks refuse before anything is sent", async () => {
  const draft = createDraft(posts());
  draft.schema.fields[1].name = "title";
  const out = await review(draft, "posts", { world });
  expect("errors" in out && out.errors.length).toBeTruthy();
  expect(fetchMock).not.toHaveBeenCalled();
});

test("a lost answer while the change runs as a job follows that job", async () => {
  vi.useFakeTimers();
  const draft = createDraft(posts());
  draft.schema.fields[0].label = "Heading";
  const landed = { ...posts(5), schema: draft.compact() };
  on(PUT, () => Promise.reject(new TypeError("Failed to fetch")));
  on(GET, json(200, { ...posts(4), pendingJob: { id: "j1", kind: "schema_change", state: "running", runAt: "2026-12-08T10:42:00Z" } }));
  const done = { id: "j1", kind: "schema_change", state: "done", attempts: 1, runAt: "", finishedAt: "", result: { collection: landed, preview: preview() } };
  on("GET /api/admin/jobs/j1", json(200, done));
  const onJob = vi.fn();
  const p = confirmSave(draft, "posts", preview(), { onJob });
  await vi.advanceTimersByTimeAsync(1000);
  expect(await p).toEqual(landed);
  expect(onJob).toHaveBeenCalled();
  vi.useRealTimers();
});

test("example titles are read by the stored title field, not a renamed one", async () => {
  on(PREVIEW, json(200, preview({ examples: [{ id: "a1aaaaaaaa", errors: [] }], invalid: 1 })));
  on("GET /api/posts", json(200, { docs: [{ id: "a1aaaaaaaa", title: "Hello world" }] }));
  const draft = createDraft(posts());
  draft.schema.fields[0].name = "headline";
  const out = await review(draft, "posts", { world });
  expect(new URL(calls("GET /api/posts")[0].url, "https://x.test").searchParams.get("select[title]")).toBe("true");
  expect("titles" in out && out.titles.get("a1aaaaaaaa")).toBe("Hello world");
});

test("a job that went missing isn't a changed content model", async () => {
  vi.useFakeTimers();
  on(PREVIEW, json(202, { job: { id: "j1", kind: "schema_preview", state: "queued", attempts: 0, runAt: "", finishedAt: null, result: null } }));
  on("GET /api/admin/jobs/j1", json(404, { title: "Not Found", status: 404 }));
  const draft = createDraft(posts());
  draft.schema.fields[0].label = "Heading";
  const p = review(draft, "posts", { world }).catch((e) => e);
  await vi.advanceTimersByTimeAsync(1000);
  expect(await p).toMatchObject({ status: 500 });
  expect(session.modelChanged).toBe(false);
  vi.useRealTimers();
});

test("a lost answer follows only a change job, not another kind", async () => {
  const draft = createDraft(posts());
  draft.schema.fields[0].label = "Heading";
  on(PUT, () => Promise.reject(new TypeError("Failed to fetch")));
  on(GET, json(200, { ...posts(4), pendingJob: { id: "j1", kind: "schema_preview", state: "running", runAt: "2026-12-08T10:42:00Z" } }));
  await expect(confirmSave(draft, "posts", preview())).rejects.toMatchObject({ status: 0 });
  expect(calls("GET /api/admin/jobs/j1")).toHaveLength(0);
});

test("the slug is derived from the plural name and checked as typed", () => {
  expect(slugOf("Products")).toBe("products");
  expect(slugOf("Site settings")).toBe("site_settings");
  expect(slugOf(" 3D Café-Prints! ")).toBe("d_caf_prints");
  expect(slugOf("x".repeat(80))).toHaveLength(64);
  expect(slugProblem("products", world)).toBeUndefined();
  expect(slugProblem(slugOf("Blocks"), world)).toBe("The server keeps this slug for itself, so pick another");
  expect(slugProblem("Products", world)).toMatch(/^Start the slug with a lowercase letter/);
  expect(slugProblem("", world)).toMatch(/^Start the slug with a lowercase letter/);
  expect(slugProblem("posts", world)).toBe("There's already a content type called posts.");
});

test("a new collection starts with a required Title used as the title", () => {
  const s = freshSchema("collection", { plural: "Products", singular: "Product", slug: "products" });
  expect(s).toEqual({
    slug: "products",
    // As the server writes it back, so a lost answer's check compares like with like.
    kind: "collection",
    labels: { singular: "Product", plural: "Products" },
    admin: { useAsTitle: "title" },
    fields: [{ name: "title", type: "text", label: "Title", required: true }],
  });
  // R15: it can be removed, and the draft is still a valid schema.
  const d = createDraft(null, s);
  d.schema.fields.splice(0, 1);
  d.schema.admin = undefined;
  expect(d.compact()).toMatchObject({ slug: "products", fields: [] });
  expect(freshSchema("global", { plural: "Site settings", singular: "Site settings", slug: "site_settings" })).toEqual({
    slug: "site_settings",
    kind: "global",
    labels: { singular: "Site settings", plural: "Site settings" },
    fields: [],
  });
  expect(freshSchema("block", { plural: "Calls to action", singular: "Call to action", slug: "cta" })).toMatchObject({ kind: "block", fields: [] });
});

test("review on a new draft makes no request and says what it creates", async () => {
  const d = createDraft(null, freshSchema("collection", { plural: "Products", singular: "Product", slug: "products" }));
  d.schema.fields.push({ name: "price", type: "number", label: "Price" }, { name: "photo", type: "upload", relationTo: "media", label: "Photo" } as never, {
    name: "category",
    type: "select",
    label: "Category",
    options: ["a"],
  } as never);
  expect(await review(d, "products", { world: [...world, { ...posts(), schema: { slug: "media", upload: {}, fields: [] } } as SchemaEntry] })).toEqual({
    creates: "Creates Products with 4 fields.",
  });
  expect(fetchMock).not.toHaveBeenCalled();
});

test("creating sends the bare schema, follows a queued create, and makes the answer the baseline", async () => {
  const s = freshSchema("block", { plural: "Calls", singular: "Call", slug: "cta" });
  const stored: SchemaEntry = { id: "c9", schemaVersion: 1, schema: s, builtin: false, dataOnly: [] };
  on("POST /api/admin/collections", json(201, stored));
  const d = createDraft(null, s);
  expect(await createFlow(d)).toEqual(stored);
  expect(calls("POST /api/admin/collections")[0].body).toEqual(s);
  expect(d.baseline).toEqual(s);
  expect(d.dirty).toBe(false);
  expect(loadSession).toHaveBeenCalled();
  expect(announceSchemas).toHaveBeenCalled();
  const job = { id: "j1", kind: "schema_create", state: "queued" };
  on("POST /api/admin/collections", json(202, { job }));
  on("GET /api/admin/jobs/j1", json(200, { ...job, state: "done", result: stored }));
  const onJob = vi.fn();
  vi.useFakeTimers();
  const p = createFlow(createDraft(null, s), { onJob });
  await vi.advanceTimersByTimeAsync(1000);
  expect(await p).toEqual(stored);
  expect(onJob).toHaveBeenCalled();
  vi.useRealTimers();
});

test("a taken slug says so", async () => {
  const s = freshSchema("collection", { plural: "Products", singular: "Product", slug: "products" });
  on("POST /api/admin/collections", json(409, { title: "Conflict", status: 409, detail: "collection `products` already exists", code: "taken" }));
  const d = createDraft(null, s);
  const e = await createFlow(d).catch((x: unknown) => x);
  expect(e).toBeInstanceOf(ApiError);
  expect(d.baseline).toBeNull();
  expect(loadSession).not.toHaveBeenCalled();
  expect(refusalLines(e as ApiError, { draft: s, baseline: s, titles: new Map() })).toEqual([
    { mark: "invalid", text: "There's already a content type called products." },
  ]);
});

test("a lost answer to a create is checked against the server", async () => {
  const s = freshSchema("collection", { plural: "Products", singular: "Product", slug: "products" });
  const stored: SchemaEntry = { id: "c9", schemaVersion: 1, schema: structuredClone(s), builtin: false, dataOnly: [] };
  const lost = () => Promise.reject(new TypeError("Failed to fetch"));
  // It landed: as a 201.
  on("POST /api/admin/collections", lost);
  on("GET /api/admin/collections/products", json(200, stored));
  const d = createDraft(null, s);
  expect(await createFlow(d)).toEqual(stored);
  expect(d.dirty).toBe(false);
  expect(loadSession).toHaveBeenCalledTimes(1);
  // It didn't, or something else holds the slug: the network error, and the draft stays.
  for (const answer of [json(404, { title: "Not Found", status: 404 }), json(200, { ...stored, schema: { ...s, labels: { singular: "Item", plural: "Items" } } })]) {
    on("POST /api/admin/collections", lost);
    on("GET /api/admin/collections/products", answer);
    const other = createDraft(null, s);
    const e = await createFlow(other).catch((x: unknown) => x);
    expect(e).toBeInstanceOf(ApiError);
    expect((e as ApiError).status).toBe(0);
    expect(other.baseline).toBeNull();
  }
  expect(loadSession).toHaveBeenCalledTimes(1);
});

test("a queued create that finds the slug taken says so", async () => {
  vi.useFakeTimers();
  const s = freshSchema("collection", { plural: "Products", singular: "Product", slug: "products" });
  const job = { id: "j2", kind: "schema_create", state: "queued" };
  on("POST /api/admin/collections", json(202, { job }));
  // A failed job's result is `{status, problem}` (collections.rs `failed`); the problem keeps its code.
  const problem = { type: "about:blank", title: "Conflict", status: 409, detail: "collection `products` already exists", code: "taken" };
  on("GET /api/admin/jobs/j2", json(200, { ...job, state: "failed", result: { status: 409, problem } }));
  const d = createDraft(null, s);
  const p = createFlow(d).catch((x: unknown) => x);
  await vi.advanceTimersByTimeAsync(1000);
  const e = await p;
  vi.useRealTimers();
  expect(e).toBeInstanceOf(ApiError);
  expect(refusalLines(e as ApiError, { draft: s, baseline: s, titles: new Map() })).toEqual([
    { mark: "invalid", text: "There's already a content type called products." },
  ]);
  expect(d.baseline).toBeNull();
});

/** An upload collection's schema as the server stores it: every upload option filled in. */
const withDefaults = (schema: Schema): Schema => ({
  ...schema,
  upload: { ...(schema.upload as object), crop: true, focalPoint: true, pasteURL: true, filesRequiredOnCreate: true, imageSizes: [{ name: "thumb", width: 300, fit: "cover" }] },
});
const uploads = (mimeTypes: string[]): Schema => ({
  slug: "shots",
  kind: "collection",
  labels: { singular: "Shot", plural: "Shots" },
  upload: { mimeTypes, imageSizes: [{ name: "thumb", width: 300 }] },
  fields: [{ name: "alt", type: "text", label: "Alt" }],
});

test("a lost create of a type the server fills defaults into is still recognised", async () => {
  const lost = () => Promise.reject(new TypeError("Failed to fetch"));
  const sent = uploads(["image/*"]);
  const stored: SchemaEntry = { id: "s1", schemaVersion: 1, schema: withDefaults(sent), builtin: false, dataOnly: [] };
  on("POST /api/admin/collections", lost);
  on("GET /api/admin/collections/shots", json(200, stored));
  const d = createDraft(null, sent);
  expect(await createFlow(d)).toEqual(stored);
  expect(d.baseline).toEqual(stored.schema);
  // A value sent that's stored otherwise isn't this create. (Its version says nothing: a new
  // row starts above any version a deleted one under the slug held.)
  for (const other of [{ ...stored, schemaVersion: 7, schema: withDefaults(uploads(["application/pdf"])) }]) {
    on("POST /api/admin/collections", lost);
    on("GET /api/admin/collections/shots", json(200, other));
    const again = createDraft(null, sent);
    await expect(createFlow(again)).rejects.toMatchObject({ status: 0 });
    expect(again.baseline).toBeNull();
  }
});

test("a lost save of an upload collection is recognised with the server's defaults", async () => {
  const entry: SchemaEntry = { id: "s1", schemaVersion: 4, schema: withDefaults(uploads(["image/*"])), builtin: false, dataOnly: [] };
  const draft = createDraft(entry);
  draft.schema.fields[0].label = "Alt text";
  // The server answers with its defaults again, and here a size it fills in too.
  const landed = { ...entry, schemaVersion: 5, schema: { ...draft.compact(), upload: { ...(draft.compact().upload as object), withoutEnlargement: true } } };
  on("PUT /api/admin/collections/shots", () => Promise.reject(new TypeError("Failed to fetch")));
  on("GET /api/admin/collections/shots", json(200, landed));
  expect(await confirmSave(draft, "shots", preview())).toEqual(landed);
  // A stored value that differs from what was sent isn't this save.
  const other = createDraft(entry);
  other.schema.fields[0].label = "Alt text";
  on("PUT /api/admin/collections/shots", () => Promise.reject(new TypeError("Failed to fetch")));
  on("GET /api/admin/collections/shots", json(200, { ...landed, schema: { ...landed.schema, fields: [{ name: "alt", type: "text", label: "Caption" }] } }));
  await expect(confirmSave(other, "shots", preview())).rejects.toMatchObject({ status: 0 });
});

test("a queued create keeps following its job through polls that get no answer", async () => {
  vi.useFakeTimers();
  const s = freshSchema("block", { plural: "Calls", singular: "Call", slug: "cta" });
  const stored: SchemaEntry = { id: "c9", schemaVersion: 1, schema: s, builtin: false, dataOnly: [] };
  const job = { id: "j3", kind: "schema_create", state: "running" };
  on("POST /api/admin/collections", json(202, { job }));
  const drop = () => Promise.reject(new TypeError("Failed to fetch"));
  on("GET /api/admin/jobs/j3", drop, drop, json(200, { ...job, state: "done", result: stored }));
  const p = createFlow(createDraft(null, s));
  await vi.advanceTimersByTimeAsync(3000);
  expect(await p).toEqual(stored);
  // Never asked for the type itself: the job says how the create ended.
  expect(calls("GET /api/admin/collections/cta")).toEqual([]);
  vi.useRealTimers();
});

test("removing the starting Title leaves the title setting to be picked again", () => {
  const s = freshSchema("collection", { plural: "Products", singular: "Product", slug: "products" });
  const d = createDraft(null, s);
  expect(checkSchema(d.schema, world)).toEqual([]);
  d.schema.fields.splice(0, 1);
  expect(checkSchema(d.schema, world).map((e) => [e.path, e.message])).toEqual([["admin.useAsTitle", "Pick a top-level field holding one short value as the title"]]);
});

test("a stored schema holds what was sent only value for value", () => {
  // Defaults beside what was sent are the server's; anything sent must be there as sent.
  expect(storedAsSent({ a: 1, list: [{ b: 2 }] }, { a: 1, z: 0, list: [{ b: 2, fit: "cover" }] })).toBe(true);
  // A `true` or `{}` sent isn't any object stored: a stricter rule there is another schema.
  expect(storedAsSent({ access: { read: true } }, { access: { read: { status: { equals: "published" } } } })).toBe(false);
  // An empty object sent holds nothing to compare, so defaults may fill it.
  expect(storedAsSent({ admin: {} }, { admin: { hidden: false } })).toBe(true);
  expect(storedAsSent({ defaultValue: true }, { defaultValue: { x: 1 } })).toBe(false);
});

test("a lost create whose stored type has a field more isn't this create", async () => {
  const s = freshSchema("collection", { plural: "Products", singular: "Product", slug: "products" });
  const more = { ...s, fields: [...s.fields, { name: "price", type: "number" }] };
  on("POST /api/admin/collections", () => Promise.reject(new TypeError("Failed to fetch")));
  on("GET /api/admin/collections/products", json(200, { id: "c9", schemaVersion: 1, schema: more, builtin: false, dataOnly: [] }));
  const d = createDraft(null, s);
  await expect(createFlow(d)).rejects.toMatchObject({ status: 0 });
  expect(d.baseline).toBeNull();
});

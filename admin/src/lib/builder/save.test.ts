import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { canonicalJson } from "#lib/form/canonical.ts";
import type { SchemaEntry } from "#lib/session.svelte.ts";
import type { Preview } from "./changes.ts";
import { createDraft } from "./draft.svelte.ts";
import { Changed, confirmSave, review, theirChanges } from "./save.ts";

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

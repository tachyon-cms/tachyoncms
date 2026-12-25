import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { createForm } from "#lib/form/form.svelte.ts";
import { reSignIn, type SchemaEntry, session } from "#lib/session.svelte.ts";
import { sendFile } from "#lib/media/upload.ts";
import { cancelSchedule, createDraft, diffOf, editImage, getSchedule, isCreateRedirect, loadDocument, publish, putSchedule, replaceFile, save, unpublish } from "./save.ts";

vi.mock("#lib/media/upload.ts", async (actual) => ({ ...(await actual<typeof import("#lib/media/upload.ts")>()), sendFile: vi.fn() }));

vi.mock("$app/navigation", () => ({ goto: vi.fn() }));
// The edit screen's lock, when a test holds one: every write merges its headers.
const lock = vi.hoisted(() => ({ headers: {} as Record<string, string> }));
vi.mock("#lib/locks/lock.ts", () => ({ lockHeaders: () => lock.headers }));
const { goto } = await import("$app/navigation");

const fetchMock = vi.fn<typeof fetch>();
const json = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
const entry: SchemaEntry = {
  id: "pages",
  schemaVersion: 1,
  schema: { slug: "pages", fields: [{ name: "title", type: "text" }] },
  builtin: false,
  dataOnly: [],
};
const ID = "0193a5b2-7c1d-7000-8000-00000000000a";
const sent = (i: number) => fetchMock.mock.calls[i] as [string, RequestInit];

beforeEach(() => vi.stubGlobal("fetch", fetchMock));
afterEach(() => {
  lock.headers = {};
  fetchMock.mockReset();
  vi.mocked(goto).mockReset();
  vi.unstubAllGlobals();
});

test("create posts then replaces the URL with the id", async () => {
  const at = (path: string) => new URL(path, "https://cms.example");
  const OTHER = "0193a5b2-7c1d-7000-8000-00000000000b";
  let whileMoving: boolean[] = [];
  vi.mocked(goto).mockImplementationOnce(async () => {
    whileMoving = [
      isCreateRedirect(at(`/admin/collections/pages/${ID}/`)),
      isCreateRedirect(at(`/admin/collections/pages/${OTHER}/`)),
      isCreateRedirect(at("/admin/collections/pages/")),
      isCreateRedirect(undefined),
    ];
  });
  const form = createForm(entry, null, "create", () => session.schemas);
  form.values.title = "Hello";
  fetchMock.mockResolvedValueOnce(json(201, { id: ID, title: "Hello", updatedAt: "2026-12-05T10:00:00.000Z" }));
  const doc = await save(form, { slug: "pages", draft: false });
  expect(doc.id).toBe(ID);
  const [url, init] = sent(0);
  expect([url, init.method, JSON.parse(String(init.body))]).toEqual(["/api/pages", "POST", { title: "Hello" }]);
  expect(goto).toHaveBeenCalledWith(`/admin/collections/pages/${ID}/`, { replace: true, state: { created: true } });
  // The leave guard lets through this one address, while the move to it runs, and no other:
  // another document or the list still asks.
  expect(whileMoving).toEqual([true, false, false, false]);
  expect(isCreateRedirect(at(`/admin/collections/pages/${ID}/`))).toBe(false);
  // Saved, so the leave guard has nothing to ask about on the way.
  expect(form.dirty).toBe(false);
});

test("what was typed while the create was on its way is patched onto the new id", async () => {
  const form = createForm(entry, null, "create", () => session.schemas);
  form.values.title = "Hello";
  let answer: (r: Response) => void = () => {};
  fetchMock.mockReturnValueOnce(new Promise<Response>((r) => (answer = r)));
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, title: "Hello again", updatedAt: "2026-12-05T10:01:00.000Z" }));
  const saving = save(form, { slug: "pages", draft: false });
  form.values.title = "Hello again";
  answer(json(201, { id: ID, title: "Hello", updatedAt: "2026-12-05T10:00:00.000Z" }));
  await saving;
  const [url, init] = sent(1);
  expect([url, init.method, JSON.parse(String(init.body))]).toEqual([`/api/pages/${ID}`, "PATCH", { title: "Hello again" }]);
  expect(new Headers(init.headers).get("tachyon-if-updated-at")).toBe("2026-12-05T10:00:00.000Z");
  expect(fetchMock).toHaveBeenCalledTimes(2);
  expect(goto).toHaveBeenCalledOnce();
  expect(form.dirty).toBe(false);
});

test("a refused follow-up patch hands what was typed to the new screen", async () => {
  const form = createForm(entry, null, "create", () => session.schemas);
  form.values.title = "Hello";
  let answer: (r: Response) => void = () => {};
  fetchMock.mockReturnValueOnce(new Promise<Response>((r) => (answer = r)));
  fetchMock.mockResolvedValueOnce(
    new Response(JSON.stringify({ title: "Unprocessable", errors: [{ path: "title", message: "is too dull" }], requestId: "r1" }), {
      status: 422,
      headers: { "content-type": "application/problem+json" },
    }),
  );
  const saving = save(form, { slug: "pages", draft: false });
  form.values.title = "Hello again";
  answer(json(201, { id: ID, title: "Hello", updatedAt: "2026-12-05T10:00:00.000Z" }));
  await saving;
  expect(goto).toHaveBeenCalledWith(`/admin/collections/pages/${ID}/`, {
    replace: true,
    state: {
      created: true,
      unsaved: {
        values: expect.objectContaining({ title: "Hello again" }),
        updatedAt: "2026-12-05T10:00:00.000Z",
        error: expect.objectContaining({ status: 422, errors: [{ path: "title", message: "is too dull" }], requestId: "r1" }),
      },
    },
  });
});

test("extra account keys ride the create POST only", async () => {
  const users: SchemaEntry = { ...entry, id: "users", schema: { slug: "users", fields: [{ name: "name", type: "text" }] } };
  const form = createForm(users, null, "create", () => session.schemas);
  form.values.name = "Ann";
  let answer: (r: Response) => void = () => {};
  fetchMock.mockReturnValueOnce(new Promise<Response>((r) => (answer = r)));
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, name: "Ann Lee", updatedAt: "2026-12-05T10:01:00.000Z" }));
  const extra = { email: "ann@example.com", role: "editor", password: "correct horse" };
  const saving = save(form, { slug: "users", draft: false, extra, state: { invited: { name: "Ann", email: extra.email } } });
  form.values.name = "Ann Lee";
  answer(json(201, { id: ID, name: "Ann", updatedAt: "2026-12-05T10:00:00.000Z" }));
  await saving;
  expect([sent(0)[0], sent(0)[1].method, JSON.parse(String(sent(0)[1].body))]).toEqual(["/api/users", "POST", { name: "Ann", ...extra }]);
  // What was typed meanwhile goes on its own: the account keys were sent once, with the create.
  expect([sent(1)[0], sent(1)[1].method, JSON.parse(String(sent(1)[1].body))]).toEqual([`/api/users/${ID}`, "PATCH", { name: "Ann Lee" }]);
  // Whatever page state the caller hands over goes with the move to the new document (C13):
  // who was invited, never the password, which the browser would keep in session history.
  expect(goto).toHaveBeenCalledWith(`/admin/collections/users/${ID}/`, { replace: true, state: { invited: { name: "Ann", email: "ann@example.com" }, created: true } });
  expect(JSON.stringify(vi.mocked(goto).mock.calls[0])).not.toContain(extra.password);
});

test("the caller's page state can't say the create was published or left typing", async () => {
  const form = createForm(entry, null, "create", () => session.schemas);
  form.values.title = "Hello";
  fetchMock.mockResolvedValueOnce(json(201, { id: ID, title: "Hello", updatedAt: "2026-12-05T10:00:00.000Z" }));
  const unsaved = { values: { title: "Stale" }, updatedAt: null, error: { status: 422, title: "x", detail: "", code: "", errors: [], requestId: "" } };
  await save(form, { slug: "pages", draft: false, state: { deleted: "Pages", published: true, unsaved, created: false } });
  const state = vi.mocked(goto).mock.calls[0]?.[1]?.state as App.PageState;
  expect([state.created, state.published, state.unsaved, state.deleted]).toEqual([true, undefined, undefined, "Pages"]);
});

test("an autosave never sends the extra keys", async () => {
  const form = createForm(entry, { id: ID, title: "Old", updatedAt: "2026-12-05T10:00:00.000Z" }, "edit", () => session.schemas);
  form.values.title = "New";
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, title: "New", updatedAt: "2026-12-05T10:05:00.000Z" }));
  await save(form, { slug: "pages", id: ID, draft: true, autosave: true, extra: { role: "editor" } });
  expect(JSON.parse(String(sent(0)[1].body))).toEqual({ title: "New" });
});

test("extra account keys ride the edit PATCH", async () => {
  const users: SchemaEntry = { ...entry, id: "users", schema: { slug: "users", fields: [{ name: "bio", type: "text" }] } };
  const form = createForm(users, { id: "u1", bio: "", updatedAt: "2026-12-05T10:00:00.000Z" }, "edit", () => session.schemas);
  form.values.bio = "x";
  fetchMock.mockResolvedValueOnce(json(200, { id: "u1", bio: "x", role: "editor", updatedAt: "2026-12-05T10:05:00.000Z" }));
  await save(form, { slug: "users", id: "u1", draft: false, extra: { role: "editor" } });
  const [url, init] = sent(0);
  expect([url, init.method, JSON.parse(String(init.body))]).toEqual(["/api/users/u1", "PATCH", { bio: "x", role: "editor" }]);
  expect(new Headers(init.headers).get("tachyon-if-updated-at")).toBe("2026-12-05T10:00:00.000Z");
  expect(form.dirty).toBe(false);
});

test("PATCH carries Tachyon-If-Updated-At and takes the answer's updatedAt", async () => {
  const form = createForm(entry, { id: ID, title: "Old", updatedAt: "2026-12-05T10:00:00.000Z" }, "edit", () => session.schemas);
  form.values.title = "New";
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, title: "New", updatedAt: "2026-12-05T10:05:00.000Z" }));
  await save(form, { slug: "pages", id: ID, draft: false });
  const [url, init] = sent(0);
  expect([url, init.method, JSON.parse(String(init.body))]).toEqual([`/api/pages/${ID}`, "PATCH", { title: "New" }]);
  expect(new Headers(init.headers).get("tachyon-if-updated-at")).toBe("2026-12-05T10:00:00.000Z");
  expect(form.updatedAt).toBe("2026-12-05T10:05:00.000Z");
  expect(form.dirty).toBe(false);
  expect(goto).not.toHaveBeenCalled();
});

test("a save the server never answered leaves the values and dirty as they were", async () => {
  const form = createForm(entry, { id: ID, title: "Old", updatedAt: "2026-12-05T10:00:00.000Z" }, "edit", () => session.schemas);
  form.values.title = "New";
  fetchMock.mockRejectedValueOnce(new TypeError("Failed to fetch"));
  await expect(save(form, { slug: "pages", id: ID, draft: false })).rejects.toMatchObject({ status: 0 });
  expect(form.values.title).toBe("New");
  expect(form.dirty).toBe(true);
  expect(form.updatedAt).toBe("2026-12-05T10:00:00.000Z");
});

test("loading reads the document and its own access together", async () => {
  fetchMock.mockImplementation(async (url) =>
    String(url).endsWith("/access") ? json(200, { update: false, fields: {} }) : json(200, { id: ID, title: "T" }),
  );
  const { doc, access } = await loadDocument("pages", ID, { draft: true });
  expect(fetchMock.mock.calls.map((c) => c[0]).sort()).toEqual([`/api/pages/${ID}/access`, `/api/pages/${ID}?depth=1&draft=true`]);
  expect(doc.title).toBe("T");
  expect(access.update).toBe(false);
});

test("a draft the caller can't read but whose published copy they can opens that copy", async () => {
  // An Author on someone else's post: the draft is a 404, the document's own answer isn't.
  const reads = (update: boolean, published: number) =>
    fetchMock.mockImplementation(async (url) => {
      const u = String(url);
      if (u.endsWith("/access")) return json(200, { update, fields: {} });
      return u.includes("draft=true") ? json(404, { title: "Not Found" }) : json(published, { id: ID, title: "Live" });
    });
  reads(false, 200);
  const { doc, access, published } = await loadDocument("posts", ID, { draft: true });
  expect(fetchMock.mock.calls.map((c) => c[0]).sort()).toEqual([`/api/posts/${ID}/access`, `/api/posts/${ID}?depth=1`, `/api/posts/${ID}?depth=1&draft=true`]);
  expect([doc.title, access.update, published]).toEqual(["Live", false, true]);

  // A caller who may change it but can't find its draft: that's a 404 to show, not a fallback.
  fetchMock.mockReset();
  reads(true, 200);
  await expect(loadDocument("posts", ID, { draft: true })).rejects.toMatchObject({ status: 404 });
  expect(fetchMock.mock.calls.map((c) => c[0])).not.toContain(`/api/posts/${ID}?depth=1`);

  // A global falls back the same way, at its own address.
  fetchMock.mockReset();
  fetchMock.mockImplementation(async (url) => {
    const u = String(url);
    if (u.endsWith("/access")) return json(200, { update: false, fields: {} });
    return u.includes("draft=true") ? json(404, { title: "Not Found" }) : json(200, { id: "g", title: "Live" });
  });
  expect((await loadDocument("site", "", { draft: true, global: true })).published).toBe(true);
  expect(fetchMock.mock.calls.map((c) => c[0])).toContain("/api/globals/site?depth=1");

  // Readable in neither copy: the access answer's own 404 stands.
  fetchMock.mockReset();
  fetchMock.mockImplementation(async () => json(404, { title: "Not Found" }));
  await expect(loadDocument("posts", ID, { draft: true })).rejects.toMatchObject({ status: 404 });
});

test("a global is read and saved at its own address", async () => {
  fetchMock.mockImplementation(async (url) =>
    String(url).endsWith("/access") ? json(200, { update: true, fields: {} }) : json(200, { id: "g", title: "Site" }),
  );
  await loadDocument("site", "", { draft: false, global: true });
  expect(fetchMock.mock.calls.map((c) => c[0]).sort()).toEqual(["/api/globals/site/access", "/api/globals/site?depth=1"]);
  fetchMock.mockReset();

  const form = createForm(entry, { title: "Site", updatedAt: "2026-12-05T10:00:00.000Z" }, "edit", () => session.schemas);
  form.values.title = "Home";
  fetchMock.mockResolvedValueOnce(json(200, { title: "Home", updatedAt: "2026-12-05T10:05:00.000Z" }));
  await save(form, { slug: "site", draft: false, global: true });
  const [url, init] = sent(0);
  expect([url, init.method, JSON.parse(String(init.body))]).toEqual(["/api/globals/site", "PATCH", { title: "Home" }]);
  expect(new Headers(init.headers).get("tachyon-if-updated-at")).toBe("2026-12-05T10:00:00.000Z");
  expect(form.updatedAt).toBe("2026-12-05T10:05:00.000Z");
  expect(goto).not.toHaveBeenCalled();
});

const drafted: SchemaEntry = { ...entry, schema: { ...entry.schema, versions: { drafts: true } } };
const T0 = "2026-12-05T10:00:00.000Z";
const T1 = "2026-12-05T10:05:00.000Z";

test("publish sends the held updatedAt and takes the answer's", async () => {
  const form = createForm(drafted, { id: ID, title: "Hi", updatedAt: T0 }, "edit", () => session.schemas);
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, title: "Hi", status: "published", updatedAt: T1 }));
  const doc = await publish(form, { slug: "pages", id: ID });
  const [url, init] = sent(0);
  expect([url, init.method, JSON.parse(String(init.body))]).toEqual([`/api/pages/${ID}/publish`, "POST", { updatedAt: T0 }]);
  expect(doc.status).toBe("published");
  expect(form.updatedAt).toBe(T1);
});

test("unpublish takes the answer's updatedAt", async () => {
  const form = createForm(drafted, { id: ID, title: "Hi", updatedAt: T0 }, "edit", () => session.schemas);
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, title: "Hi", status: "draft", updatedAt: T1 }));
  await unpublish(form, { slug: "pages", id: ID });
  expect([sent(0)[0], sent(0)[1].method]).toEqual([`/api/pages/${ID}/unpublish`, "POST"]);
  expect(form.updatedAt).toBe(T1);
});

test("scheduling puts both times and leaves the form as it is", async () => {
  const form = createForm(drafted, { id: ID, title: "Hi", updatedAt: T0 }, "edit", () => session.schemas);
  form.values.title = "typed meanwhile";
  const times = { publishAt: "2030-01-01T09:00:00.000Z", unpublishAt: null };
  fetchMock.mockResolvedValueOnce(json(200, times));
  expect(await putSchedule({ slug: "pages", id: ID }, times)).toEqual(times);
  expect([sent(0)[0], sent(0)[1].method, JSON.parse(String(sent(0)[1].body))]).toEqual([`/api/pages/${ID}/schedule`, "PUT", times]);
  expect(fetchMock).toHaveBeenCalledOnce();
  expect([form.values.title, form.updatedAt, form.dirty]).toEqual(["typed meanwhile", T0, true]);
});

test("cancelling a schedule deletes it", async () => {
  fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 }));
  await cancelSchedule({ slug: "pages", id: ID });
  expect([sent(0)[0], sent(0)[1].method]).toEqual([`/api/pages/${ID}/schedule`, "DELETE"]);
});

test("the schedule and the diff read their routes", async () => {
  fetchMock.mockResolvedValueOnce(json(200, { publishAt: null, unpublishAt: null }));
  fetchMock.mockResolvedValueOnce(json(200, { from: "published", to: "draft", changes: [{ path: "title" }] }));
  expect(await getSchedule({ slug: "pages", id: ID })).toEqual({ publishAt: null, unpublishAt: null });
  expect((await diffOf({ slug: "pages", id: ID })).changes).toHaveLength(1);
  expect(fetchMock.mock.calls.map((c) => c[0])).toEqual([`/api/pages/${ID}/schedule`, `/api/pages/${ID}/diff?from=published&to=draft`]);
});

test("publishing or unpublishing with unsaved changes is refused, so none are lost", async () => {
  const form = createForm(drafted, { id: ID, title: "Hi", updatedAt: T0 }, "edit", () => session.schemas);
  form.values.title = "typed";
  await expect(unpublish(form, { slug: "pages", id: ID })).rejects.toThrow();
  await expect(publish(form, { slug: "pages", id: ID })).rejects.toThrow();
  expect(fetchMock).not.toHaveBeenCalled();
  expect(form.values.title).toBe("typed");
});

test("publish on create patches what was typed meanwhile and arrives announcing it", async () => {
  const form = createForm(drafted, null, "create", () => session.schemas);
  form.values.title = "Hello";
  fetchMock.mockResolvedValueOnce(json(201, { id: ID, title: "Hello", updatedAt: T0 }));
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, title: "Hello again", updatedAt: T1 }));
  await save(form, {
    slug: "pages",
    draft: true,
    publish: async () => {
      form.values.title = "Hello again";
    },
  });
  expect([sent(1)[0], sent(1)[1].method]).toEqual([`/api/pages/${ID}`, "PATCH"]);
  expect(goto).toHaveBeenCalledWith(`/admin/collections/pages/${ID}/`, { replace: true, state: { created: true, published: true } });
});

test("publish on create still says published when the save after it is refused", async () => {
  const form = createForm(drafted, null, "create", () => session.schemas);
  form.values.title = "Hello";
  fetchMock.mockResolvedValueOnce(json(201, { id: ID, title: "Hello", updatedAt: T0 }));
  fetchMock.mockResolvedValueOnce(
    new Response(JSON.stringify({ title: "Validation failed", status: 422, errors: [{ path: "title", message: "is too long" }] }), {
      status: 422,
      headers: { "content-type": "application/problem+json" },
    }),
  );
  await save(form, {
    slug: "pages",
    draft: true,
    publish: async () => {
      form.values.title = "Hello again";
    },
  });
  const state = vi.mocked(goto).mock.calls[0][1]?.state as { published?: boolean; unsaved?: unknown };
  expect(state.published).toBe(true);
  expect(state.unsaved).toBeTruthy();
});

test("an autosave patches with ?autosave=true", async () => {
  const form = createForm(drafted, { id: ID, title: "Hi", updatedAt: T0 }, "edit", () => session.schemas);
  form.values.title = "typed";
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, title: "typed", updatedAt: T1 }));
  await save(form, { slug: "pages", id: ID, draft: true, autosave: true });
  expect([sent(0)[0], sent(0)[1].method]).toEqual([`/api/pages/${ID}?autosave=true`, "PATCH"]);
});

test("a new document's first autosave posts it and reads its access", async () => {
  const form = createForm(drafted, null, "create", () => session.schemas);
  form.values.title = "Hello";
  fetchMock.mockResolvedValueOnce(json(201, { id: ID, title: "Hello", updatedAt: T0 }));
  fetchMock.mockResolvedValueOnce(json(200, { update: true, delete: true }));
  const got = await createDraft(form, "pages");
  expect(fetchMock.mock.calls.map((c) => [c[0], (c[1] as RequestInit).method])).toEqual([
    ["/api/pages", "POST"],
    [`/api/pages/${ID}/access`, "GET"],
  ]);
  expect(got.access).toEqual({ update: true, delete: true });
  expect([form.dirty, form.updatedAt]).toEqual([false, T0]);
  expect(goto).not.toHaveBeenCalled();
});

test("a replaced file goes as a multipart PATCH with the form's changes, on the time it holds", async () => {
  const form = createForm(entry, { id: ID, title: "Old", updatedAt: "2026-12-05T10:00:00.000Z" }, "edit", () => session.schemas);
  form.values.title = "New";
  const file = new File(["x"], "dog.png", { type: "image/png" });
  let headers: Record<string, string> | undefined;
  vi.mocked(sendFile).mockImplementationOnce(async (_s, _f, _d, o) => {
    headers = o.headers?.();
    return { id: ID, title: "New", filename: "dog.png", updatedAt: "2026-12-05T10:02:00.000Z" };
  });
  const onProgress = vi.fn();
  await replaceFile(form, { slug: "pages", id: ID }, file, { onProgress });
  expect(sendFile).toHaveBeenCalledWith("pages", file, { title: "New" }, expect.objectContaining({ id: ID, onProgress }));
  expect(headers).toEqual({ "tachyon-if-updated-at": "2026-12-05T10:00:00.000Z" });
  expect(form.updatedAt).toBe("2026-12-05T10:02:00.000Z");
  expect(form.dirty).toBe(false);
  vi.mocked(sendFile).mockReset();
});

test("create with a file posts it as multipart, with the fields beside it", async () => {
  const form = createForm(entry, null, "create", () => session.schemas);
  form.values.title = "Pic";
  const file = new File(["x"], "cat.png", { type: "image/png" });
  vi.mocked(sendFile).mockResolvedValueOnce({ id: ID, title: "Pic", updatedAt: "2026-12-05T10:00:00.000Z" });
  await save(form, { slug: "pages", draft: false, file });
  expect(sendFile).toHaveBeenCalledWith("pages", file, { title: "Pic" }, expect.anything());
  expect(fetchMock).not.toHaveBeenCalled();
  expect(goto).toHaveBeenCalledWith(`/admin/collections/pages/${ID}/`, { replace: true, state: { created: true } });
  vi.mocked(sendFile).mockReset();
});

test("a replace sends none of what the server sets, and reads the draft back when the answer is short", async () => {
  // As the server lists them (`edit/fixtures/permalink.json`): what it sets from the file is read-only.
  const ro = { builtin: true, admin: { readOnly: true } };
  const files: SchemaEntry = {
    id: "pics",
    schemaVersion: 1,
    schema: { slug: "pics", fields: [{ name: "alt", type: "text" }], upload: {} },
    builtin: false,
    dataOnly: [
      { name: "filename", type: "text", ...ro },
      { name: "mimeType", type: "text", ...ro },
      { name: "filesize", type: "number", ...ro },
      { name: "width", type: "number", ...ro },
      { name: "height", type: "number", ...ro },
      { name: "url", type: "text", computed: true, ...ro },
      { name: "sizes", type: "group", ...ro, fields: [] },
    ],
  };
  const form = createForm(files, { id: ID, alt: "A", filename: "a.png", mimeType: "image/png", filesize: 5, width: 1, height: 1, url: "/a", sizes: {}, updatedAt: "2026-12-05T10:00:00.000Z" }, "edit", () => session.schemas);
  Object.assign(form.values, { alt: "B", filename: "z.png", mimeType: "image/gif", filesize: 9, width: 2, height: 2, url: "/z", sizes: { x: {} } });
  // An answer without updatedAt (the caller can't read what they wrote): the draft is read back.
  vi.mocked(sendFile).mockResolvedValueOnce({ id: ID });
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, alt: "B", updatedAt: "2026-12-05T10:03:00.000Z" }));
  await replaceFile(form, { slug: "pics", id: ID, draft: true }, new File(["x"], "b.png", { type: "image/png" }), { onProgress: () => {} });
  expect(vi.mocked(sendFile).mock.calls[0][2]).toEqual({ alt: "B" });
  expect(sent(0)[0]).toBe(`/api/pics/${ID}?depth=1&draft=true`);
  vi.mocked(sendFile).mockReset();
});

test("an image edit is a JSON PATCH with uploadEdits and the unsaved changes, waiting for sizes", async () => {
  const form = createForm(entry, { id: ID, title: "Old", updatedAt: "2026-12-05T10:00:00.000Z" }, "edit", () => session.schemas);
  form.values.title = "New";
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, title: "New", width: 200, updatedAt: "2026-12-05T10:03:00.000Z" }));
  const edits = { crop: { x: 0, y: 0, width: 200, height: 150, unit: "px" }, focalPoint: { x: 40, y: 60 } };
  await editImage(form, { slug: "pages", id: ID }, edits);
  const [url, init] = sent(0);
  expect(init.method).toBe("PATCH");
  expect(url).toBe(`/api/pages/${ID}?wait=true`);
  expect(new Headers(init.headers).get("tachyon-if-updated-at")).toBe("2026-12-05T10:00:00.000Z");
  expect(JSON.parse(String(init.body))).toEqual({ title: "New", uploadEdits: edits });
  expect(form.updatedAt).toBe("2026-12-05T10:03:00.000Z");
  expect(form.dirty).toBe(false);
});

test("every edit-screen write carries the lock headers", async () => {
  lock.headers = { "tachyon-if-not-locked": "true", "tachyon-lock-token": "tcl_a" };
  const has = (init: RequestInit | undefined) => {
    const h = new Headers(init?.headers);
    return [h.get("tachyon-if-not-locked"), h.get("tachyon-lock-token")];
  };
  const both = ["true", "tcl_a"];
  const form = createForm(drafted, { id: ID, title: "Hi", updatedAt: T0 }, "edit", () => session.schemas);
  form.values.title = "New";
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, title: "New", updatedAt: T1 }));
  await save(form, { slug: "pages", id: ID, draft: true });
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, title: "New", status: "published", updatedAt: T0 }));
  await publish(form, { slug: "pages", id: ID });
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, title: "New", status: "draft", updatedAt: T1 }));
  await unpublish(form, { slug: "pages", id: ID });
  fetchMock.mockResolvedValueOnce(json(200, { publishAt: null, unpublishAt: null }));
  await putSchedule({ slug: "pages", id: ID }, { publishAt: null });
  fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 }));
  await cancelSchedule({ slug: "pages", id: ID });
  fetchMock.mockResolvedValueOnce(json(200, { id: ID, title: "New", updatedAt: T0 }));
  await editImage(form, { slug: "pages", id: ID }, { crop: { x: 0 } });
  expect(fetchMock.mock.calls.map(([, init]) => [init?.method, ...has(init)])).toEqual(
    ["PATCH", "POST", "POST", "PUT", "DELETE", "PATCH"].map((m) => [m, ...both]),
  );
  let headers: Record<string, string> | undefined;
  vi.mocked(sendFile).mockImplementationOnce(async (_s, _f, _d, o) => {
    headers = o.headers?.();
    return { id: ID, title: "New", updatedAt: T1 };
  });
  await replaceFile(form, { slug: "pages", id: ID }, new File(["x"], "dog.png", { type: "image/png" }), { onProgress: () => {} });
  expect(headers).toEqual({ "tachyon-if-updated-at": T0, ...lock.headers });
  vi.mocked(sendFile).mockReset();
});

test("a save held over a re-sign-in goes with the lock token a renew took meanwhile", async () => {
  const ann = { id: "u1", email: "ann@example.com", role: "admin", name: "Ann" };
  Object.assign(session, { me: ann });
  lock.headers = { "tachyon-if-not-locked": "true", "tachyon-lock-token": "tcl_a" };
  let signedIn = false;
  const patches: (string | null)[] = [];
  fetchMock.mockImplementation(async (url, init) => {
    const path = String(url).split("?")[0];
    if (path === "/api/auth/login") return json(200, { user: ann });
    if (path === "/api/auth/me") return signedIn ? json(200, ann) : json(401, { status: 401, title: "Signed out" });
    if (path.endsWith("/access") || path.startsWith("/api/admin/")) return json(200, { docs: [], collections: {}, globals: {} });
    if (init?.method === "PATCH") {
      patches.push(new Headers(init.headers).get("tachyon-lock-token"));
      return signedIn ? json(200, { id: ID, title: "New", updatedAt: T1 }) : json(401, { status: 401, title: "Signed out" });
    }
    return json(200, {});
  });
  const form = createForm(drafted, { id: ID, title: "Hi", updatedAt: T0 }, "edit", () => session.schemas);
  form.values.title = "New";
  const saving = save(form, { slug: "pages", id: ID, draft: true });
  await vi.waitFor(() => expect(session.expired).toBe(true));
  // The lock's renew, held too, went first after the re-sign-in and took a new token.
  lock.headers = { "tachyon-if-not-locked": "true", "tachyon-lock-token": "tcl_b" };
  signedIn = true;
  await reSignIn(ann.email, "pw");
  await saving;
  expect(patches).toEqual(["tcl_a", "tcl_b"]);
});

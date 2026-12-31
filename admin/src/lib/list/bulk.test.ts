import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { addText } from "#lib/i18n/t.ts";
import trashText from "#lib/i18n/trash.json";
import usersText from "#lib/i18n/users.json";
import { session } from "#lib/session.svelte.ts";
import { allMatching, failure, undoChange, move, pool, publish, purge, restore, running, summary, trash, unpublish, type Item } from "./bulk.ts";

const fetchMock = vi.fn<typeof fetch>();
const json = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": status < 300 ? "application/json" : "application/problem+json" },
  });
const refused = (detail: string, status = 403) => json(status, { title: "Forbidden", status, detail });
const calls = () => fetchMock.mock.calls.map(([url, init]) => ({ url: decodeURIComponent(String(url)), method: init?.method, body: init?.body }));
const items = (n: number, from = 0): Item[] => Array.from({ length: n }, (_, i) => ({ id: `id${from + i}`, title: `Doc ${from + i}` }));

beforeEach(() => vi.stubGlobal("fetch", fetchMock));
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

test("pool never runs more than 4", async () => {
  let now = 0;
  let most = 0;
  const out = await pool([1, 2, 3, 4, 5, 6, 7, 8, 9], 4, async (x) => {
    most = Math.max(most, ++now);
    await new Promise((r) => setTimeout(r, 2));
    now--;
    return x * 10;
  });
  expect(most).toBe(4);
  expect(out.map((r) => (r.ok ? r.value : null))).toEqual([10, 20, 30, 40, 50, 60, 70, 80, 90]);
});

test("an error in one item doesn't stop the rest", async () => {
  const out = await pool([1, 2, 3], 4, async (x) => {
    if (x === 2) throw new Error("no");
    return x;
  });
  expect(out.map((r) => r.ok)).toEqual([true, false, true]);
  expect(out[1]).toMatchObject({ ok: false, error: new Error("no") });
});

test("trash deletes each and names each refusal with its reason", async () => {
  fetchMock.mockImplementation(async (url) => (String(url).endsWith("/id1") ? refused("You can only change documents you created.") : new Response(null, { status: 204 })));
  const seen: number[] = [];
  const out = await trash("posts", items(3), (done) => seen.push(done));
  expect(calls().map((c) => `${c.method} ${c.url}`).sort()).toEqual(["DELETE /api/posts/id0", "DELETE /api/posts/id1", "DELETE /api/posts/id2"]);
  expect(out.done.map((i) => i.id)).toEqual(["id0", "id2"]);
  expect(out.failed).toEqual([{ item: { id: "id1", title: "Doc 1" }, reason: "You can only change documents you created." }]);
  expect(seen.at(-1)).toBe(3);
});

test("undo after a partial trash restores only the moved ones", async () => {
  fetchMock.mockImplementation(async (url) => (String(url).endsWith("/id1") ? refused("No.") : new Response(null, { status: 204 })));
  const out = await trash("posts", items(3));
  fetchMock.mockReset();
  fetchMock.mockImplementation(async () => json(200, {}));
  const back = await restore("posts", out.done);
  expect(calls().map((c) => `${c.method} ${c.url}`).sort()).toEqual(["POST /api/posts/trash/id0/restore", "POST /api/posts/trash/id2/restore"]);
  expect(back.done).toHaveLength(2);
});

test("publish sends chunks of 100 to publish-batch", async () => {
  fetchMock.mockImplementation(async () => json(200, { docs: [] }));
  const out = await publish("posts", items(101));
  const sent = calls();
  expect(sent.map((c) => `${c.method} ${c.url}`)).toEqual(["POST /api/publish-batch", "POST /api/publish-batch"]);
  const bodies = sent.map((c) => JSON.parse(String(c.body)) as { documents: { collection: string; id: string }[] });
  expect(bodies.map((b) => b.documents.length)).toEqual([100, 1]);
  expect(bodies[1].documents[0]).toEqual({ collection: "posts", id: "id100" });
  expect(out.done).toHaveLength(101);
  expect(out.failed).toEqual([]);
});

test("a refused batch falls back to single publishes", async () => {
  fetchMock.mockImplementation(async (url) => {
    const u = String(url);
    if (u.endsWith("/publish-batch")) return json(422, { title: "Invalid", status: 422, detail: "documents.1: bad", documents: [1] });
    if (u.includes("/id1/")) return refused("Title is required.", 422);
    return json(200, { id: "x" });
  });
  const out = await publish("posts", items(3));
  const singles = calls().filter((c) => !c.url.endsWith("publish-batch"));
  expect(singles.map((c) => `${c.method} ${c.url}`).sort()).toEqual([
    "POST /api/posts/id0/publish",
    "POST /api/posts/id1/publish",
    "POST /api/posts/id2/publish",
  ]);
  expect(singles.every((c) => c.body === "{}")).toBe(true);
  expect(out.done.map((i) => i.id)).toEqual(["id0", "id2"]);
  expect(out.failed).toEqual([{ item: { id: "id1", title: "Doc 1" }, reason: "Title is required." }]);
});

test("unpublish posts to each, four at a time", async () => {
  fetchMock.mockImplementation(async () => json(200, {}));
  const out = await unpublish("posts", items(2));
  expect(calls().map((c) => `${c.method} ${c.url}`).sort()).toEqual(["POST /api/posts/id0/unpublish", "POST /api/posts/id1/unpublish"]);
  expect(out.done).toHaveLength(2);
});

test("move patches only the folder, or null for the top level", async () => {
  fetchMock.mockImplementation(async () => json(200, {}));
  await move("pics", items(1), "f1");
  await move("pics", items(1, 1), null);
  expect(calls().map((c) => `${c.method} ${c.url} ${String(c.body)}`)).toEqual([
    'PATCH /api/pics/id0 {"folder":"f1"}',
    'PATCH /api/pics/id1 {"folder":null}',
  ]);
});

test("allMatching pages through the ids, 100 at a time, with the list's query", async () => {
  fetchMock.mockImplementation(async (url) => {
    const p = Number(new URL(String(url), "https://x").searchParams.get("page"));
    const n = p < 3 ? 100 : 50;
    return json(200, { totalDocs: 250, docs: items(n, (p - 1) * 100).map(({ id, title }) => ({ id, title })) });
  });
  const out = await allMatching("/api/posts", { where: { title: { like: "a" } }, sort: "-updatedAt", page: 4, limit: 10, select: { id: true, title: true } });
  expect(out).not.toBe("too-many");
  expect((out as unknown[]).length).toBe(250);
  const urls = calls().map((c) => c.url);
  expect(urls).toHaveLength(3);
  for (const [i, u] of urls.entries()) {
    expect(u).toContain(`page=${i + 1}`);
    expect(u).toContain("limit=100");
    expect(u).toContain("where[title][like]=a");
    expect(u).toContain("select[id]=true");
  }
});

test("over 1000 matching refuses", async () => {
  fetchMock.mockImplementation(async () => json(200, { totalDocs: 1001, docs: items(100) }));
  expect(await allMatching("/api/posts", {})).toBe("too-many");
  expect(fetchMock).toHaveBeenCalledTimes(1);
});

test("the summary reads as D16 says", () => {
  const label = { one: "post", other: "posts" };
  const failed = [{ item: { id: "x", title: "Spring sale" }, reason: "You can only trash your own posts." }];
  expect(summary("trash", { done: items(11), failed }, label)).toBe(
    "Moved 11 posts to the Trash. 1 couldn't be moved: Spring sale (you can only trash your own posts).",
  );
  expect(summary("trash", { done: items(1), failed: [] }, label)).toBe("Moved 1 post to the Trash.");
  expect(summary("publish", { done: items(2), failed: [...failed, ...failed] }, label)).toBe(
    "Published 2 posts. 2 couldn't be published: Spring sale (you can only trash your own posts) and Spring sale (you can only trash your own posts).",
  );
  expect(summary("unpublish", { done: items(3), failed: [] }, label)).toBe("Unpublished 3 posts.");
  expect(summary("move", { done: items(2), failed: [] }, label, "Cakes")).toBe("Moved 2 posts to Cakes.");
  expect(summary("restore", { done: items(2), failed: [] }, label)).toBe("2 posts are back from the Trash.");
});

test("bulk delete words", () => {
  // The users words load with the users list, not with every list (N5).
  addText(usersText);
  const label = { one: "user", other: "users" };
  const failed = [{ item: { id: "x", title: "Ann" }, reason: "This is the last Admin. Make someone else an Admin first." }];
  expect(summary("delete", { done: items(2), failed }, label)).toBe(
    "Deleted 2 users. 1 couldn't be deleted: Ann (this is the last Admin. Make someone else an Admin first).",
  );
  expect(summary("delete", { done: items(1), failed: [] }, label)).toBe("Deleted 1 user.");
  expect(running("delete", 1, 3)).toBe("Deleting 1 of 3…");
});

test("a delete someone else got to first counts as done only when asked", async () => {
  fetchMock.mockImplementation(async (url) =>
    String(url).endsWith("/id1") ? refused("Not found.", 404) : new Response(null, { status: 204 }),
  );
  expect((await trash("users", items(2), undefined, undefined, true)).done.map((i) => i.id)).toEqual(["id0", "id1"]);
  // A trash keeps the 404 as a failure: Undo mustn't bring back what it didn't move.
  expect((await trash("posts", items(2))).failed.map((f) => f.item.id)).toEqual(["id1"]);
});

test("a reason keeps an acronym's capitals", () => {
  expect(failure({ item: { id: "x", title: "A" }, reason: "API keys can't do that." })).toBe("A (API keys can't do that)");
});

test("once the signal fires, no new item starts", async () => {
  const ctl = new AbortController();
  const started: number[] = [];
  const out = await pool(
    [1, 2, 3, 4, 5, 6, 7, 8],
    2,
    async (x) => {
      started.push(x);
      if (x === 2) ctl.abort();
      await new Promise((r) => setTimeout(r, 1));
      return x;
    },
    ctl.signal,
  );
  expect(started).toEqual([1, 2]);
  expect(out.map((r) => r.ok)).toEqual([true, true, false, false, false, false, false, false]);
});

test("an aborted trash sends nothing more", async () => {
  const ctl = new AbortController();
  fetchMock.mockImplementation(async () => {
    await new Promise((r) => setTimeout(r, 1));
    ctl.abort();
    return new Response(null, { status: 204 });
  });
  const out = await trash("posts", items(9), undefined, ctl.signal);
  expect(fetchMock.mock.calls.length).toBe(4);
  expect(out.done).toHaveLength(4);
  expect(out.failed).toHaveLength(5);
});

test("allMatching names each document once when pages overlap", async () => {
  fetchMock.mockImplementation(async (url) => {
    const p = Number(new URL(String(url), "https://x").searchParams.get("page"));
    // A document added meanwhile pushes the first page's last one onto the second.
    return json(200, { totalDocs: 150, docs: p === 1 ? items(100) : items(51, 99) });
  });
  const out = await allMatching("/api/posts", {});
  expect((out as Item[]).map((d) => d.id)).toEqual(items(150).map((d) => d.id));
});

for (const [what, answer] of [
  ["403", () => refused("You may not publish here.")],
  ["401", () => json(401, { title: "Unauthorized", status: 401, detail: "Sign in again." })],
  ["500", () => json(500, { title: "Internal server error", status: 500, detail: "Boom." })],
] as const) {
  test(`a batch refused with ${what} fails the whole chunk with that reason, sending nothing else`, async () => {
    fetchMock.mockImplementation(async () => answer());
    const out = await publish("posts", items(3));
    // A 401 also has the session checked, which isn't a publish.
    expect(calls().filter((c) => c.url.includes("publish"))).toHaveLength(1);
    expect(out.done).toEqual([]);
    expect(out.failed.map((f) => f.item.id)).toEqual(["id0", "id1", "id2"]);
    expect(new Set(out.failed.map((f) => f.reason)).size).toBe(1);
  });
}

test("a batch that gets no answer fails the whole chunk, sending nothing else", async () => {
  fetchMock.mockImplementation(async () => {
    throw new TypeError("offline");
  });
  const out = await publish("posts", items(2));
  expect(fetchMock).toHaveBeenCalledTimes(1);
  expect(out.failed).toHaveLength(2);
});

test("a batch refused with 403 for one named document falls back to singles", async () => {
  fetchMock.mockImplementation(async (url) => {
    const u = String(url);
    if (u.endsWith("/publish-batch")) return json(403, { title: "Forbidden", status: 403, detail: "documents.1: You can only change documents you created.", documents: [1] });
    if (u.includes("/id1/")) return refused("You can only change documents you created.");
    return json(200, { id: "x" });
  });
  const out = await publish("posts", items(3));
  expect(calls().filter((c) => !c.url.endsWith("publish-batch")).map((c) => c.url).sort()).toEqual([
    "/api/posts/id0/publish",
    "/api/posts/id1/publish",
    "/api/posts/id2/publish",
  ]);
  expect(out.done.map((i) => i.id)).toEqual(["id0", "id2"]);
  expect(out.failed).toEqual([{ item: { id: "id1", title: "Doc 1" }, reason: "You can only change documents you created." }]);
});

for (const status of [408, 429]) {
  test(`a batch answered ${status} fails the whole chunk, sending no singles`, async () => {
    fetchMock.mockImplementation(async () => json(status, { title: "Try later", status, detail: "Not now." }));
    const out = await publish("posts", items(2));
    expect(calls().filter((c) => c.url.includes("publish"))).toHaveLength(1);
    expect(out.failed.map((f) => f.reason)).toEqual(["Not now.", "Not now."]);
  });
}

test("undoing a change on an inert box puts back its partial state too", () => {
  // A click on an indeterminate box clears `indeterminate` before the change is heard.
  const box = { checked: true, indeterminate: false };
  undoChange(box, true);
  expect(box).toEqual({ checked: false, indeterminate: true });
  undoChange(box);
  expect(box).toEqual({ checked: true, indeterminate: true });
});

test("purge words", () => {
  addText(trashText);
  const label = { one: "post", other: "posts" };
  expect(summary("purge", { done: items(2), failed: [] }, label)).toBe("Deleted 2 posts.");
  expect(summary("purge", { done: items(1), failed: [{ item: { id: "x", title: "Ann" }, reason: "Forbidden" }] }, label)).toBe(
    "Deleted 1 post. 1 couldn't be deleted: Ann (forbidden).",
  );
  expect(running("purge", 1, 3)).toBe("Deleting 1 of 3…");
});

test("purge deletes each from the Trash, one already gone counting as done", async () => {
  fetchMock.mockImplementation(async (url) =>
    String(url).endsWith("/id1") ? json(404, { title: "Not Found", status: 404 }) : String(url).endsWith("/id2") ? refused("No.") : new Response(null, { status: 204 }),
  );
  const out = await purge("posts", items(4));
  expect(calls().map((c) => `${c.method} ${c.url}`).sort()).toEqual([
    "DELETE /api/posts/trash/id0",
    "DELETE /api/posts/trash/id1",
    "DELETE /api/posts/trash/id2",
    "DELETE /api/posts/trash/id3",
  ]);
  expect(out.done.map((i) => i.id)).toEqual(["id0", "id1", "id3"]);
  expect(out.failed.map((f) => [f.item.id, f.reason])).toEqual([["id2", "No."]]);
});

test("a refused restore keeps its first error and the server's errors", async () => {
  const errors = [
    { path: "slug", message: "the draft: must be unique" },
    { path: "title", message: "is required" },
  ];
  fetchMock.mockImplementation(async (url) => (String(url).includes("/id1/") ? json(422, { title: "Validation failed", status: 422, errors }) : json(200, {})));
  const out = await restore("posts", items(2));
  expect(out.failed).toEqual([{ item: { id: "id1", title: "Doc 1" }, reason: "the draft: must be unique", errors, code: undefined, requestId: undefined }]);
});

const locked = (body: Record<string, unknown>) => json(423, { title: "Locked", status: 423, code: "locked", detail: "Ana is editing this document.", ...body });
const headersOf = (n: number) => new Headers(fetchMock.mock.calls[n][1]?.headers);

test("bulk writes ask not to land on held documents", async () => {
  fetchMock.mockImplementation(async () => json(200, {}));
  await trash("posts", items(1));
  await unpublish("posts", items(1));
  await move("posts", items(1), null);
  await publish("posts", items(1));
  expect(fetchMock).toHaveBeenCalledTimes(4);
  for (let n = 0; n < 4; n++) {
    expect(headersOf(n).get("tachyon-if-not-locked")).toBe("true");
    expect(headersOf(n).has("tachyon-lock-token")).toBe(false);
  }
  // Users have no locks [B3]: their delete goes as it always did.
  fetchMock.mockClear();
  await trash("users", items(1), undefined, undefined, true);
  expect(headersOf(0).has("tachyon-if-not-locked")).toBe(false);
});

test("a 423 reads as who is editing it", async () => {
  fetchMock.mockImplementation(async (url) =>
    String(url).endsWith("/id1") ? locked({ lockedBy: { id: "u2", name: "Ana" } }) : String(url).endsWith("/id2") ? locked({ lockedBy: null }) : new Response(null, { status: 204 }),
  );
  const out = await trash("posts", [items(1)[0], { id: "id1", title: "Spring sale" }, items(1, 2)[0]]);
  expect(out.failed.map((f) => f.reason)).toEqual(["Ana is editing it", "Someone is editing it"]);
  // A name keeps its capital in the sentence; the withheld one reads as any other reason.
  expect(summary("trash", { done: [], failed: out.failed }, { one: "post", other: "posts" })).toContain("Spring sale (Ana is editing it) and Doc 2 (someone is editing it).");
});

test("a 423 without the locked code still keeps the holder's capital", async () => {
  fetchMock.mockImplementation(async () => json(423, { title: "Locked", status: 423, lockedBy: { id: "u2", name: "Ana" } }));
  for (const out of [await trash("posts", items(1)), await unpublish("posts", items(1)), await move("posts", items(1), null)]) {
    expect(failure(out.failed[0])).toBe("Doc 0 (Ana is editing it)");
  }
});

test("a locked entry stops the batch and publishes nothing until Publish the others", async () => {
  fetchMock.mockImplementation(async () => locked({ lockedBy: { id: "u2", name: "Ana" }, entries: [{ index: 1, collection: "posts", id: "id1", lockedBy: { id: "u2", name: "Ana" } }] }));
  const out = await publish("posts", items(3));
  expect(calls().map((c) => c.url)).toEqual(["/api/publish-batch"]);
  expect(out.done).toEqual([]);
  expect(out.failed).toEqual([{ item: items(1, 1)[0], reason: "Ana is editing it", named: true, code: "locked" }]);
  expect(out.held).toEqual([items(1)[0], items(1, 2)[0]]);
  expect(summary("publish", out, { one: "post", other: "posts" })).toBe("Published 0 posts. 1 couldn't be published: Doc 1 (Ana is editing it). 2 not published yet.");
  expect(summary("publish", { done: [], failed: [], held: items(1) }, { one: "post", other: "posts" })).toBe("Published 0 posts. 1 not published yet.");
  fetchMock.mockReset();
  fetchMock.mockImplementation(async () => json(200, { docs: [] }));
  const again = await publish("posts", out.held!);
  expect(calls().map((c) => c.url)).toEqual(["/api/publish-batch"]);
  expect((JSON.parse(String(calls()[0].body)) as { documents: { id: string }[] }).documents.map((d) => d.id)).toEqual(["id0", "id2"]);
  expect(again).toEqual({ done: out.held, failed: [] });
});

test("a 423 in the first chunk sends no second chunk", async () => {
  fetchMock.mockImplementation(async () => locked({ lockedBy: null, entries: [{ index: 0, collection: "posts", id: "id0", lockedBy: null }] }));
  const all = items(102);
  const out = await publish("posts", all);
  expect(calls()).toHaveLength(1);
  expect(out.failed.map((f) => [f.item.id, f.reason])).toEqual([["id0", "Someone is editing it"]]);
  expect(out.held).toEqual(all.slice(1));
  expect(out.done).toEqual([]);
});

test("a 423 naming none of the chunk fails the chunk rather than holding it for ever", async () => {
  fetchMock.mockImplementation(async () => locked({ lockedBy: { id: "u2", name: "Ana" } }));
  const out = await publish("posts", items(2));
  expect(out.failed.map((f) => f.reason)).toEqual(["Ana is editing it", "Ana is editing it"]);
  expect(out.held).toBeUndefined();
});

test("a 423 for your own other tab says so", async () => {
  session.me = { id: "me", email: "me@example.com", role: "admin", name: "Me" };
  try {
    fetchMock.mockImplementation(async () => locked({ lockedBy: { id: "me", name: "Me" } }));
    const out = await unpublish("posts", items(1));
    expect(out.failed[0].reason).toBe("You're editing this in another tab.");
    expect(failure(out.failed[0])).toBe("Doc 0 (you're editing this in another tab)");
  } finally {
    session.me = null;
  }
});

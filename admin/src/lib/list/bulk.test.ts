import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { allMatching, failure, move, pool, publish, restore, summary, trash, unpublish, type Item } from "./bulk.ts";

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
  const out = await allMatching("posts", { where: { title: { like: "a" } }, sort: "-updatedAt", page: 4, limit: 10, select: { id: true, title: true } });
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
  expect(await allMatching("posts", {})).toBe("too-many");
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

test("a reason keeps an acronym's capitals", () => {
  expect(failure({ item: { id: "x", title: "A" }, reason: "API keys can't do that." })).toBe("A (API keys can't do that)");
});

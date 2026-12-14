import { afterEach, expect, test, vi } from "vitest";
import { downloadAll } from "./download.ts";

vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
const { request } = await import("#lib/api/client.ts");

afterEach(() => vi.mocked(request).mockReset());

const docs = (from: number, n: number) => Array.from({ length: n }, (_, i) => ({ id: `d${from + i}` }));

test("download pages through every live document", async () => {
  const pages = [
    { docs: docs(0, 100), hasNextPage: true, nextCursor: "c1" },
    { docs: docs(100, 100), hasNextPage: true, nextCursor: "c2" },
    { docs: docs(200, 30), hasNextPage: false },
  ];
  vi.mocked(request).mockImplementation(async () => pages.shift() as never);
  const blob = await downloadAll({ slug: "products", versions: { drafts: true } });
  const calls = vi.mocked(request).mock.calls;
  expect(calls).toHaveLength(3);
  expect(calls.map(([m, p, o]) => [m, p, o?.query])).toEqual([
    ["GET", "/api/products", { limit: 100, depth: 0, draft: true }],
    ["GET", "/api/products", { limit: 100, depth: 0, draft: true, after: "c1" }],
    ["GET", "/api/products", { limit: 100, depth: 0, draft: true, after: "c2" }],
  ]);
  const held = JSON.parse(await blob.text()) as { id: string }[];
  expect(held).toHaveLength(230);
  expect(new Set(held.map((d) => d.id)).size).toBe(230);
  expect(blob.type).toBe("application/json");
});

test("a type without drafts isn't asked for them, which the server refuses", async () => {
  vi.mocked(request).mockResolvedValueOnce({ docs: docs(0, 2), hasNextPage: true, page: 1 } as never).mockResolvedValueOnce({ docs: docs(2, 1), hasNextPage: false, page: 2 } as never);
  const blob = await downloadAll({ slug: "notes" });
  expect(vi.mocked(request).mock.calls.map(([, , o]) => o?.query)).toEqual([
    { limit: 100, depth: 0 },
    { limit: 100, depth: 0, page: 2 },
  ]);
  expect(JSON.parse(await blob.text())).toHaveLength(3);
});

test("a global is its one document", async () => {
  vi.mocked(request).mockResolvedValue({ tagline: "Hi" } as never);
  const blob = await downloadAll({ slug: "site", kind: "global" });
  expect(vi.mocked(request).mock.calls.map(([m, p, o]) => [m, p, o?.query])).toEqual([["GET", "/api/globals/site", { depth: 0 }]]);
  expect(JSON.parse(await blob.text())).toEqual([{ tagline: "Hi" }]);
});

test("an empty page in between still makes valid JSON", async () => {
  vi.mocked(request)
    .mockResolvedValueOnce({ docs: docs(0, 1), hasNextPage: true, nextCursor: "a" } as never)
    .mockResolvedValueOnce({ docs: [], hasNextPage: true, nextCursor: "b" } as never)
    .mockResolvedValueOnce({ docs: docs(1, 1), hasNextPage: false } as never);
  expect(JSON.parse(await (await downloadAll({ slug: "notes" })).text())).toEqual([{ id: "d0" }, { id: "d1" }]);
});

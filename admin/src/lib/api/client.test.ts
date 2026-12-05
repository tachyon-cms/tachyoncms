import { afterEach, beforeEach, expect, test, vi } from "vitest";

const fetchMock = vi.fn<typeof fetch>();
let api: typeof import("./client.ts");
let errors: typeof import("./errors.ts");

beforeEach(async () => {
  vi.resetModules();
  vi.stubGlobal("fetch", fetchMock);
  api = await import("./client.ts");
  errors = await import("./errors.ts");
});
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

const json = (body: unknown, status = 200) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });

test("sends JSON with the query and parses the answer", async () => {
  fetchMock.mockResolvedValueOnce(json({ ok: 1 }));
  const out = await api.request("POST", "/api/posts", { query: { depth: 0 }, json: { title: "a" } });
  expect(out).toEqual({ ok: 1 });
  const [url, init] = fetchMock.mock.calls[0];
  expect(url).toBe("/api/posts?depth=0");
  expect(init?.body).toBe('{"title":"a"}');
  expect(new Headers(init?.headers).get("content-type")).toBe("application/json");
});

test("never sends Authorization and never follows redirects", async () => {
  fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 }));
  await api.request("GET", "/api/posts", { headers: { Authorization: "Bearer x", "Tachyon-If-Updated-At": "t" } });
  const init = fetchMock.mock.calls[0][1];
  expect(init).toMatchObject({ credentials: "same-origin", redirect: "error" });
  const headers = new Headers(init?.headers);
  expect(headers.has("authorization")).toBe(false);
  expect(headers.get("tachyon-if-updated-at")).toBe("t");
});

test("a 204 answers undefined", async () => {
  fetchMock.mockResolvedValueOnce(new Response(null, { status: 204 }));
  expect(await api.request("POST", "/api/auth/logout")).toBeUndefined();
});

test("a problem answer throws an ApiError", async () => {
  fetchMock.mockResolvedValueOnce(
    new Response(JSON.stringify({ title: "Conflict", status: 409, detail: "d", code: "stale", requestId: "r" }), {
      status: 409,
      headers: { "content-type": "application/problem+json" },
    }),
  );
  await expect(api.request("PATCH", "/api/posts/1", { json: {} })).rejects.toMatchObject({
    status: 409,
    code: "stale",
    requestId: "r",
  });
});

test("a network failure is an ApiError with status 0", async () => {
  fetchMock.mockRejectedValueOnce(new TypeError("Failed to fetch"));
  const e = await api.request("GET", "/api/posts").catch((e: unknown) => e);
  expect(e).toBeInstanceOf(errors.ApiError);
  expect((e as InstanceType<typeof errors.ApiError>).status).toBe(0);
});

test("an abort stays an abort", async () => {
  fetchMock.mockRejectedValueOnce(new DOMException("aborted", "AbortError"));
  await expect(api.request("GET", "/api/posts")).rejects.toMatchObject({ name: "AbortError" });
});

test("a form body goes as is, without a JSON content type", async () => {
  fetchMock.mockResolvedValueOnce(json({}));
  const form = new FormData();
  await api.request("POST", "/api/media", { form });
  const init = fetchMock.mock.calls[0][1];
  expect(init?.body).toBe(form);
  expect(new Headers(init?.headers).has("content-type")).toBe(false);
});

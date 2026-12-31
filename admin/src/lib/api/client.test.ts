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

test("a 2xx answer that isn't JSON is an ApiError", async () => {
  fetchMock.mockResolvedValueOnce(new Response("<html>", { status: 200, headers: { "x-request-id": "r9" } }));
  const e = await api.request("GET", "/api/posts").catch((e: unknown) => e);
  expect(e).toBeInstanceOf(errors.ApiError);
  expect(e).toMatchObject({ status: 200, requestId: "r9" });
});

// Just enough of XMLHttpRequest for upload(): each test drives the instance by hand.
class FakeXhr {
  static last: FakeXhr | undefined;
  status = 0;
  responseText = "";
  headers: Record<string, string> = {};
  upload: { onprogress?: (e: { loaded: number; total: number }) => void } = {};
  onload?: () => void;
  onerror?: () => void;
  onabort?: () => void;
  sent = false;
  opened: string[] = [];
  sentHeaders: Record<string, string> = {};
  setRequestHeader(name: string, value: string) {
    this.sentHeaders[name.toLowerCase()] = value;
  }
  constructor() {
    FakeXhr.last = this;
  }
  open(method: string, url: string) {
    this.opened = [method, url];
  }
  send() {
    this.sent = true;
  }
  abort() {
    this.onabort?.();
  }
  getResponseHeader(name: string) {
    return this.headers[name.toLowerCase()] ?? null;
  }
  answer(status: number, body: string, headers: Record<string, string>) {
    Object.assign(this, { status, responseText: body, headers });
    this.onload?.();
  }
}

test("upload reports progress and parses the answer", async () => {
  vi.stubGlobal("XMLHttpRequest", FakeXhr);
  const progress: number[][] = [];
  const done = api.upload("/api/media", new FormData(), (loaded, total) => progress.push([loaded, total]));
  const xhr = FakeXhr.last!;
  expect(xhr.opened).toEqual(["POST", "/api/media"]);
  xhr.upload.onprogress?.({ loaded: 5, total: 10 });
  xhr.answer(201, '{"id":"m1"}', { "content-type": "application/json" });
  expect(await done).toEqual({ id: "m1" });
  expect(progress).toEqual([[5, 10]]);
});

test("upload turns a problem answer into an ApiError", async () => {
  vi.stubGlobal("XMLHttpRequest", FakeXhr);
  const done = api.upload("/api/media", new FormData(), () => {});
  FakeXhr.last!.answer(413, '{"title":"Too large","status":413,"requestId":"r1"}', {
    "content-type": "application/problem+json",
  });
  await expect(done).rejects.toMatchObject({ name: "ApiError", status: 413, title: "Too large", requestId: "r1" });
});

test("aborting an upload mid-flight rejects with an AbortError", async () => {
  vi.stubGlobal("XMLHttpRequest", FakeXhr);
  const ctl = new AbortController();
  const done = api.upload("/api/media", new FormData(), () => {}, ctl.signal);
  ctl.abort();
  await expect(done).rejects.toMatchObject({ name: "AbortError" });
});

test("an upload aborted before it starts rejects without sending", async () => {
  vi.stubGlobal("XMLHttpRequest", FakeXhr);
  FakeXhr.last = undefined;
  const ctl = new AbortController();
  ctl.abort();
  await expect(api.upload("/api/media", new FormData(), () => {}, ctl.signal)).rejects.toMatchObject({
    name: "AbortError",
  });
  expect(FakeXhr.last).toBeUndefined();
});

test("upload can PATCH with headers, as replacing a file does", async () => {
  vi.stubGlobal("XMLHttpRequest", FakeXhr);
  const done = api.upload("/api/media/m1?wait=true", new FormData(), () => {}, undefined, {
    method: "PATCH",
    headers: { "tachyon-if-updated-at": "2026-12-05T10:00:00.000Z" },
  });
  const xhr = FakeXhr.last!;
  expect(xhr.opened).toEqual(["PATCH", "/api/media/m1?wait=true"]);
  expect(xhr.sentHeaders).toEqual({ "tachyon-if-updated-at": "2026-12-05T10:00:00.000Z" });
  xhr.answer(200, '{"id":"m1"}', { "content-type": "application/json" });
  expect(await done).toEqual({ id: "m1" });
});

const busy = (retryAfter: string) =>
  new Response(JSON.stringify({ title: "Service Unavailable", status: 503, detail: "The server is busy." }), {
    status: 503,
    headers: { "content-type": "application/problem+json", "retry-after": retryAfter },
  });

test("a read the server is too busy for is tried once more after its Retry-After", async () => {
  vi.useFakeTimers();
  try {
    fetchMock.mockResolvedValueOnce(busy("1")).mockResolvedValueOnce(json({ ok: 1 }));
    const out = api.request("GET", "/api/posts");
    await vi.advanceTimersByTimeAsync(999);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(await out).toEqual({ ok: 1 });
    expect(fetchMock).toHaveBeenCalledTimes(2);
  } finally {
    vi.useRealTimers();
  }
});

test("a second busy answer, a long wait and a write all reach the caller untried", async () => {
  vi.useFakeTimers();
  try {
    fetchMock.mockResolvedValueOnce(busy("1")).mockResolvedValueOnce(busy("1"));
    const twice = api.request("GET", "/api/posts");
    const caught = expect(twice).rejects.toMatchObject({ status: 503, extra: { retryAfter: 1 } });
    await vi.advanceTimersByTimeAsync(1000);
    await caught;
    expect(fetchMock).toHaveBeenCalledTimes(2);
  } finally {
    vi.useRealTimers();
  }
  fetchMock.mockReset();
  fetchMock.mockResolvedValueOnce(busy("30"));
  await expect(api.request("GET", "/api/posts")).rejects.toMatchObject({ status: 503, extra: { retryAfter: 30 } });
  fetchMock.mockResolvedValueOnce(busy("1"));
  await expect(api.request("POST", "/api/posts", { json: {} })).rejects.toMatchObject({ status: 503 });
  expect(fetchMock).toHaveBeenCalledTimes(2);
});

test("a read cancelled while it waits to try again stops there", async () => {
  vi.useFakeTimers();
  try {
    fetchMock.mockResolvedValueOnce(busy("2"));
    const stop = new AbortController();
    const out = api.request("GET", "/api/posts", { signal: stop.signal });
    const caught = expect(out).rejects.toMatchObject({ name: "AbortError" });
    await vi.advanceTimersByTimeAsync(500);
    stop.abort();
    await caught;
    await vi.advanceTimersByTimeAsync(5000);
    expect(fetchMock).toHaveBeenCalledTimes(1);
  } finally {
    vi.useRealTimers();
  }
});

/** A fetch that never answers until its signal aborts, then rejects as `reject(signal)` says. */
const hang = (reject: (s: AbortSignal) => unknown = (s) => s.reason) =>
  fetchMock.mockImplementationOnce(
    (_u, init) =>
      new Promise((_r, fail) => {
        // As fetch does, a signal already aborted rejects at once.
        if (init?.signal?.aborted) return fail(reject(init.signal));
        init?.signal?.addEventListener("abort", () => fail(reject(init.signal!)));
      }),
  );

test("a send past its timeout fails as a lost connection, however the browser words the abort", async () => {
  vi.useFakeTimers();
  try {
    hang();
    const timed = api.request("POST", "/api/posts/d1/lock", { timeout: 1000 });
    timed.catch(() => {});
    await vi.advanceTimersByTimeAsync(1000);
    await expect(timed).rejects.toMatchObject({ name: "ApiError", status: 0 });
    // Some browsers reject a reasoned abort as a plain AbortError: still ours, still a lost connection.
    hang(() => new DOMException("The operation was aborted.", "AbortError"));
    const plain = api.request("POST", "/api/posts/d1/lock", { timeout: 1000 });
    plain.catch(() => {});
    await vi.advanceTimersByTimeAsync(1000);
    await expect(plain).rejects.toMatchObject({ name: "ApiError", status: 0 });
  } finally {
    vi.useRealTimers();
  }
});

test("a caller's signal still cancels a send with a timeout, as a cancel; and one aborted first never waits", async () => {
  vi.useFakeTimers();
  try {
    hang();
    const ctl = new AbortController();
    const sent = api.request("POST", "/api/posts/d1/lock", { timeout: 1000, signal: ctl.signal });
    sent.catch(() => {});
    ctl.abort();
    await expect(sent).rejects.toMatchObject({ name: "AbortError" });
    hang();
    const again = api.request("POST", "/api/posts/d1/lock", { timeout: 1000, signal: ctl.signal });
    again.catch(() => {});
    await expect(again).rejects.toMatchObject({ name: "AbortError" });
  } finally {
    vi.useRealTimers();
  }
});

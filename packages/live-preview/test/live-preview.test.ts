import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  LivePreviewError,
  isDocumentEvent,
  isLivePreviewEvent,
  mergeData,
  ready,
  subscribe,
  unsubscribe,
} from "@tachyoncms/live-preview";

const SERVER = "https://cms.example.com";
const ROUTE = `${SERVER}/api/posts/p1/live-preview`;

type Call = { url: string; init: RequestInit };

/** A window with an admin parent, and a request handler that answers what each test says. */
function setup(answer: (call: Call) => Promise<Response>) {
  const parent = { postMessage: vi.fn() };
  vi.stubGlobal("window", Object.assign(new EventTarget(), { parent, opener: null }));
  const calls: Call[] = [];
  const requestHandler = vi.fn((url: string, init: RequestInit) => {
    const call = { url, init };
    calls.push(call);
    return answer(call);
  });
  const post = (data: unknown, origin = SERVER) =>
    window.dispatchEvent(new MessageEvent("message", { data, origin }));
  const change = (data: Record<string, unknown>, origin?: string) =>
    post({ type: "tachyon-live-preview", collection: "posts", id: "p1", data }, origin);
  const token = (t: string, origin?: string) =>
    post({ type: "tachyon-live-preview-token", token: t, expiresAt: "2026-12-02T00:10:00Z" }, origin);
  return { parent, calls, requestHandler, change, token };
}

const json = (body: unknown, status = 200) =>
  Promise.resolve(new Response(JSON.stringify(body), { status }));

/** Echoes the sent data back as the merged document. */
const echo = ({ init }: Call) => json({ id: "p1", ...JSON.parse(String(init.body)).data });

const tokenOf = (c: Call) => (c.init.headers as Record<string, string>).authorization;

beforeEach(() => vi.useFakeTimers());
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("origin checks", () => {
  const msg = (origin: string, data: unknown) => new MessageEvent("message", { origin, data });
  const change = { type: "tachyon-live-preview", data: {} };

  it("takes serverURL as an origin, whatever its path or trailing slash", () => {
    for (const url of [SERVER, `${SERVER}/`, `${SERVER}/admin/`, "https://cms.example.com:443"]) {
      expect(isLivePreviewEvent(msg(SERVER, change), url)).toBe(true);
    }
  });

  it("refuses any other origin", () => {
    for (const origin of [
      "https://evil.example.com",
      "http://cms.example.com",
      "https://cms.example.com:8443",
      "null",
    ]) {
      expect(isLivePreviewEvent(msg(origin, change), SERVER)).toBe(false);
      expect(isDocumentEvent(msg(origin, { type: "tachyon-document-event", id: "1" }), SERVER)).toBe(false);
    }
  });

  it("tells the kinds apart, and refuses a change with no data", () => {
    const event = { type: "tachyon-document-event", collection: "posts", id: "1", operation: "update" };
    expect(isDocumentEvent(msg(SERVER, event), SERVER)).toBe(true);
    expect(isLivePreviewEvent(msg(SERVER, event), SERVER)).toBe(false);
    expect(isLivePreviewEvent(msg(SERVER, { type: "tachyon-live-preview", ready: true }), SERVER)).toBe(false);
    expect(isLivePreviewEvent(msg(SERVER, "tachyon-live-preview"), SERVER)).toBe(false);
  });

  it("ignores a token and a change from another origin", async () => {
    const t = setup(echo);
    const callback = vi.fn();
    subscribe({ callback, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_evil", "https://evil.example.com");
    t.change({ title: "x" }, "https://evil.example.com");
    t.change({ title: "y" });
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(0);
    t.token("tcp_a_good");
    await vi.runAllTimersAsync();
    expect(t.calls.map(tokenOf)).toEqual(["Bearer tcp_a_good"]);
    expect(callback).toHaveBeenCalledWith({ id: "p1", title: "y" });
  });
});

describe("ready", () => {
  it("goes to the parent, to serverURL's origin only", () => {
    const t = setup(echo);
    ready(`${SERVER}/admin/`);
    expect(t.parent.postMessage).toHaveBeenCalledWith({ type: "tachyon-live-preview", ready: true }, SERVER);
  });

  it("goes to the opener when there is one", () => {
    setup(echo);
    const opener = { postMessage: vi.fn() };
    Object.assign(window, { opener });
    ready(SERVER);
    expect(opener.postMessage).toHaveBeenCalledWith({ type: "tachyon-live-preview", ready: true }, SERVER);
  });

  it("is sent by subscribe", () => {
    const t = setup(echo);
    subscribe({ callback: () => {}, serverURL: SERVER });
    expect(t.parent.postMessage).toHaveBeenCalledOnce();
  });
});

describe("subscribe", () => {
  it("holds a change until a token arrives", async () => {
    const t = setup(echo);
    const callback = vi.fn();
    subscribe({ callback, serverURL: SERVER, depth: 2, requestHandler: t.requestHandler });
    t.change({ title: "before the token" });
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(0);

    t.token("tcp_a_one");
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(1);
    expect(t.calls[0]!.url).toBe(ROUTE);
    expect(JSON.parse(String(t.calls[0]!.init.body))).toEqual({ data: { title: "before the token" }, depth: 2 });
    expect(callback).toHaveBeenCalledExactlyOnceWith({ id: "p1", title: "before the token" });

    // A rotation alone sends nothing again.
    t.token("tcp_a_two");
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(1);
  });

  it("waits for the next token after a 401, then sends the latest change", async () => {
    const t = setup((call) => (tokenOf(call) === "Bearer tcp_a_old" ? json({}, 401) : echo(call)));
    const callback = vi.fn();
    subscribe({ callback, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_old");
    t.change({ title: "one" });
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(1);
    expect(callback).not.toHaveBeenCalled();

    // No token now: a change waits.
    t.change({ title: "two" });
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(1);

    t.token("tcp_a_new");
    await vi.runAllTimersAsync();
    expect(t.calls.map(tokenOf)).toEqual(["Bearer tcp_a_old", "Bearer tcp_a_new"]);
    expect(callback).toHaveBeenCalledExactlyOnceWith({ id: "p1", title: "two" });
  });

  it("retries at once when a new token came while the 401 was in flight", async () => {
    let fail!: () => void;
    const t = setup((call) =>
      tokenOf(call) === "Bearer tcp_a_old"
        ? new Promise((resolve) => (fail = () => resolve(new Response(null, { status: 401 }))))
        : echo(call),
    );
    const callback = vi.fn();
    subscribe({ callback, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_old");
    t.change({ title: "one" });
    await vi.runAllTimersAsync();
    t.token("tcp_a_new");
    fail();
    await vi.runAllTimersAsync();
    expect(t.calls.map(tokenOf)).toEqual(["Bearer tcp_a_old", "Bearer tcp_a_new"]);
    expect(callback).toHaveBeenCalledExactlyOnceWith({ id: "p1", title: "one" });
  });

  it("debounces a burst of changes into one request", async () => {
    const t = setup(echo);
    const callback = vi.fn();
    subscribe({ callback, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_one");
    for (const title of ["H", "He", "Hel", "Hell", "Hello"]) {
      t.change({ title });
      await vi.advanceTimersByTimeAsync(20);
    }
    expect(t.calls).toHaveLength(0);
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(1);
    expect(callback).toHaveBeenCalledExactlyOnceWith({ id: "p1", title: "Hello" });
  });

  it("aborts the request in flight when a newer change arrives", async () => {
    const signals: AbortSignal[] = [];
    const t = setup((call) => {
      signals.push(call.init.signal!);
      if (signals.length > 1) return echo(call);
      // The first never answers; only its abort ends it.
      return new Promise((_, reject) =>
        call.init.signal!.addEventListener("abort", () => reject(call.init.signal!.reason)),
      );
    });
    const callback = vi.fn();
    subscribe({ callback, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_one");
    t.change({ title: "old" });
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(1);
    t.change({ title: "new" });
    expect(signals[0]!.aborted).toBe(true);
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(2);
    expect(callback).toHaveBeenCalledExactlyOnceWith({ id: "p1", title: "new" });
  });

  it("leaves the last answer after another error, and sends the next change", async () => {
    let status = 403;
    const t = setup((call) => (status === 200 ? echo(call) : json({}, status)));
    const callback = vi.fn();
    subscribe({ callback, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_one");
    t.change({ title: "refused" });
    await vi.runAllTimersAsync();
    expect(callback).not.toHaveBeenCalled();
    status = 200;
    t.change({ title: "taken" });
    await vi.runAllTimersAsync();
    expect(callback).toHaveBeenCalledExactlyOnceWith({ id: "p1", title: "taken" });
  });

  it("stops listening, and aborts what's in flight, on unsubscribe", async () => {
    let signal: AbortSignal | undefined;
    const t = setup((call) => {
      signal = call.init.signal!;
      return new Promise(() => {});
    });
    const callback = vi.fn();
    const sub = subscribe({ callback, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_one");
    t.change({ title: "one" });
    await vi.runAllTimersAsync();
    unsubscribe(sub);
    expect(signal!.aborted).toBe(true);
    t.change({ title: "two" });
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(1);
  });

  it("keeps the token out of the URL and storage", async () => {
    const t = setup(echo);
    subscribe({ callback: () => {}, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_secret");
    t.change({ title: "x" });
    await vi.runAllTimersAsync();
    expect(t.calls[0]!.url).not.toContain("tcp_a_secret");
    expect(t.calls[0]!.init.credentials).toBe("omit");
  });
});

describe("mergeData", () => {
  it("posts data and depth with the token as a bearer", async () => {
    const t = setup(echo);
    await mergeData({
      serverURL: `${SERVER}/`,
      token: "tcp_a_one",
      collection: "posts",
      id: "p1",
      data: { title: "x" },
      depth: 0,
      requestHandler: t.requestHandler,
    });
    const [call] = t.calls;
    expect(call!.url).toBe(ROUTE);
    expect(call!.init.method).toBe("POST");
    expect(call!.init.headers).toEqual({
      authorization: "Bearer tcp_a_one",
      "content-type": "application/json",
    });
    expect(JSON.parse(String(call!.init.body))).toEqual({ data: { title: "x" }, depth: 0 });
  });

  it("leaves depth out when not given, so the server's default applies", async () => {
    const t = setup(echo);
    await mergeData({ serverURL: SERVER, token: "t", collection: "posts", id: "p1", data: {}, requestHandler: t.requestHandler });
    expect(JSON.parse(String(t.calls[0]!.init.body))).toEqual({ data: {} });
  });

  it("uses the global route, a custom apiRoute, and encodes each segment", async () => {
    const t = setup(echo);
    const base = { token: "t", data: {}, requestHandler: t.requestHandler };
    await mergeData({ ...base, serverURL: `${SERVER}/cms`, apiRoute: "/v1/", global: "home" });
    await mergeData({ ...base, serverURL: SERVER, collection: "a b", id: "x/y" });
    expect(t.calls.map((c) => c.url)).toEqual([
      `${SERVER}/cms/v1/globals/home/live-preview`,
      `${SERVER}/api/a%20b/x%2Fy/live-preview`,
    ]);
  });

  it("throws the status of an error answer", async () => {
    const t = setup(() => json({ title: "Unauthorized" }, 401));
    const err = await mergeData({ serverURL: SERVER, token: "t", global: "home", data: {}, requestHandler: t.requestHandler }).catch((e) => e);
    expect(err).toBeInstanceOf(LivePreviewError);
    expect(err.status).toBe(401);
  });

  it("refuses a message naming no document", async () => {
    setup(echo);
    await expect(mergeData({ serverURL: SERVER, token: "t", data: {} })).rejects.toThrow(/global, or a collection and an id/);
  });
});

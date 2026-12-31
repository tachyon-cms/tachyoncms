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

/** A message as the browser delivers it. Node's MessageEvent takes no window as `source`. */
function message(data: unknown, origin = SERVER, source: unknown = window.parent) {
  const event = new MessageEvent("message", { data, origin });
  Object.defineProperty(event, "source", { value: source });
  return event;
}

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
  const post = (data: unknown, origin = SERVER, source: unknown = parent) =>
    window.dispatchEvent(message(data, origin, source));
  const change = (data: Record<string, unknown>, origin?: string) =>
    post({ type: "tachyon-live-preview", collection: "posts", id: "p1", data }, origin);
  const token = (t: string, origin?: string) =>
    post({ type: "tachyon-live-preview-token", token: t, expiresAt: "2026-12-02T00:10:00Z" }, origin);
  return { parent, calls, requestHandler, change, token, post };
}

const json = (body: unknown, status = 200) =>
  Promise.resolve(new Response(JSON.stringify(body), { status }));

/** Echoes the sent data back as the merged document. */
const echo = ({ init }: Call) => json({ id: "p1", ...JSON.parse(String(init.body)).data });

const tokenOf = (c: Call) => (c.init.headers as Record<string, string>).authorization;

beforeEach(() => {
  vi.useFakeTimers();
  // No jitter on a backoff, unless a test asks for it.
  vi.spyOn(Math, "random").mockReturnValue(0);
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("origin checks", () => {
  beforeEach(() => setup(echo));
  const msg = (origin: string, data: unknown) => message(data, origin);
  const change = { type: "tachyon-live-preview", data: {} };

  it("takes serverURL as an origin, with or without a trailing slash or default port", () => {
    for (const url of [SERVER, `${SERVER}/`, "https://cms.example.com:443"]) {
      expect(isLivePreviewEvent(msg(SERVER, change), url)).toBe(true);
    }
  });

  it("refuses a serverURL that isn't an http(s) origin, at subscribe", () => {
    for (const url of [
      "cms.example.com",
      "localhost:3000",
      "/admin",
      "file:///tmp/x",
      // An opaque origin, `"null"`, with nothing after it to trip the path check.
      "file:///",
      "ftp://cms.example.com",
      "data:text/html,x",
      `${SERVER}/admin`,
      `${SERVER}/admin/`,
      `${SERVER}/?x=1`,
      `${SERVER}/#x`,
      "https://user:pw@cms.example.com",
    ]) {
      expect(() => subscribe({ callback: () => {}, serverURL: url }), url).toThrow(TypeError);
      expect(() => isLivePreviewEvent(msg("null", change), url), url).toThrow(TypeError);
    }
  });

  it("refuses an apiRoute that isn't a path, at subscribe", () => {
    for (const apiRoute of ["api", "//evil.example.com/api", "https://evil.example.com/api", "/\\evil.example.com", "/\t/evil.example.com"]) {
      expect(() => subscribe({ callback: () => {}, serverURL: SERVER, apiRoute }), apiRoute).toThrow(TypeError);
    }
  });

  it("refuses a message from any window but the admin's, even on its origin", () => {
    const other = { postMessage: vi.fn() };
    expect(isLivePreviewEvent(message(change, SERVER, other), SERVER)).toBe(false);
    expect(isLivePreviewEvent(message(change, SERVER, null), SERVER)).toBe(false);
    expect(isDocumentEvent(message({ type: "tachyon-document-event", id: "1" }, SERVER, other), SERVER)).toBe(false);
    // The opener, when there is one, is the admin; the parent then isn't.
    const opener = { postMessage: vi.fn() };
    Object.assign(window, { opener });
    expect(isLivePreviewEvent(message(change, SERVER, opener), SERVER)).toBe(true);
    expect(isLivePreviewEvent(message(change, SERVER, window.parent), SERVER)).toBe(false);
  });

  it("refuses every message on a page nothing embeds or opened", () => {
    vi.stubGlobal("window", Object.assign(new EventTarget(), { opener: null }));
    Object.assign(window, { parent: window });
    expect(isLivePreviewEvent(message(change, SERVER, window), SERVER)).toBe(false);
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

  it("ignores a token from another window on the admin's origin", async () => {
    const t = setup(echo);
    subscribe({ callback: () => {}, serverURL: SERVER, requestHandler: t.requestHandler });
    t.post({ type: "tachyon-live-preview-token", token: "tcp_a_other", expiresAt: "" }, SERVER, {});
    t.change({ title: "y" });
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(0);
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
    ready(`${SERVER}/`);
    expect(t.parent.postMessage).toHaveBeenCalledWith({ type: "tachyon-live-preview", ready: true }, SERVER);
  });

  it("goes to the opener when there is one", () => {
    setup(echo);
    const opener = { postMessage: vi.fn() };
    Object.assign(window, { opener });
    ready(SERVER);
    expect(opener.postMessage).toHaveBeenCalledWith({ type: "tachyon-live-preview", ready: true }, SERVER);
  });

  it("isn't sent from a page nothing embeds or opened", () => {
    vi.stubGlobal("window", Object.assign(new EventTarget(), { opener: null, postMessage: vi.fn() }));
    Object.assign(window, { parent: window });
    ready(SERVER);
    expect(window.postMessage).not.toHaveBeenCalled();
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

  it("drops an answer that resolves after a newer change, though the handler ignored the abort", async () => {
    let release!: () => void;
    const t = setup((call) => {
      // The first ignores its signal and answers late.
      if (t.calls.length === 1) return new Promise((r) => (release = () => r(echo(call))));
      return echo(call);
    });
    const callback = vi.fn();
    subscribe({ callback, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_one");
    t.change({ title: "old" });
    await vi.runAllTimersAsync();
    t.change({ title: "new" });
    await vi.runAllTimersAsync();
    release();
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(2);
    expect(callback).toHaveBeenCalledExactlyOnceWith({ id: "p1", title: "new" });
  });

  it("never calls back after unsubscribe, though the handler ignored the abort", async () => {
    let release!: () => void;
    const t = setup((call) => new Promise((r) => (release = () => r(echo(call)))));
    const callback = vi.fn();
    const onError = vi.fn();
    const sub = subscribe({ callback, onError, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_one");
    t.change({ title: "one" });
    await vi.runAllTimersAsync();
    unsubscribe(sub);
    release();
    await vi.runAllTimersAsync();
    expect(callback).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();
  });

  it("waits out a 429's or 503's Retry-After, then sends the latest change, reporting nothing", async () => {
    for (const status of [429, 503]) {
      let refuse = true;
      const t = setup((call) =>
        refuse
          ? Promise.resolve(new Response("{}", { status, headers: { "retry-after": "3" } }))
          : echo(call),
      );
      const callback = vi.fn();
      const onError = vi.fn();
      subscribe({ callback, onError, serverURL: SERVER, requestHandler: t.requestHandler });
      t.token("tcp_a_one");
      t.change({ title: "one" });
      await vi.advanceTimersByTimeAsync(100);
      expect(t.calls).toHaveLength(1);
      refuse = false;
      // A newer change inside the wait goes nowhere until it's over.
      t.change({ title: "two" });
      await vi.advanceTimersByTimeAsync(2_900);
      expect(t.calls).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(100);
      expect(t.calls).toHaveLength(2);
      expect(JSON.parse(String(t.calls[1]!.init.body)).data).toEqual({ title: "two" });
      expect(callback).toHaveBeenCalledExactlyOnceWith({ id: "p1", title: "two" });
      expect(onError).not.toHaveBeenCalled();
      vi.unstubAllGlobals();
    }
  });

  it("bounds the wait: a minute at most, five seconds without a readable Retry-After", async () => {
    for (const [header, wait] of [["3600", 60_000], [null, 5_000], ["soon", 5_000]] as const) {
      let refuse = true;
      const headers: Record<string, string> = header === null ? {} : { "retry-after": header };
      const t = setup((call) => (refuse ? Promise.resolve(new Response("{}", { status: 429, headers })) : echo(call)));
      const callback = vi.fn();
      const stop = subscribe({ callback, serverURL: SERVER, requestHandler: t.requestHandler });
      t.token("tcp_a_one");
      t.change({ title: "one" });
      await vi.advanceTimersByTimeAsync(100);
      refuse = false;
      await vi.advanceTimersByTimeAsync(wait - 1);
      expect(t.calls, String(header)).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(1);
      expect(t.calls, String(header)).toHaveLength(2);
      expect(callback).toHaveBeenCalledOnce();
      unsubscribe(stop);
      vi.unstubAllGlobals();
    }
  });

  it("adds up to half a second of jitter to the wait", async () => {
    vi.spyOn(Math, "random").mockReturnValue(0.999);
    let refuse = true;
    const t = setup((call) =>
      refuse ? Promise.resolve(new Response("{}", { status: 503, headers: { "retry-after": "1" } })) : echo(call),
    );
    subscribe({ callback: () => {}, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_one");
    t.change({ title: "one" });
    await vi.advanceTimersByTimeAsync(100);
    refuse = false;
    await vi.advanceTimersByTimeAsync(1_490);
    expect(t.calls).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(10);
    expect(t.calls).toHaveLength(2);
  });

  it("keeps trying a refused change while it waits, and stops on unsubscribe", async () => {
    const t = setup(() => Promise.resolve(new Response("{}", { status: 429, headers: { "retry-after": "1" } })));
    const stop = subscribe({ callback: () => {}, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_one");
    t.change({ title: "one" });
    await vi.advanceTimersByTimeAsync(100);
    await vi.advanceTimersByTimeAsync(2_000);
    expect(t.calls).toHaveLength(3);
    unsubscribe(stop);
    await vi.runAllTimersAsync();
    expect(t.calls).toHaveLength(3);
  });

  it("leaves the last answer after another error, and sends the next change", async () => {
    let status = 403;
    const t = setup((call) => (status === 200 ? echo(call) : json({}, status)));
    const callback = vi.fn();
    const onError = vi.fn();
    subscribe({ callback, onError, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_one");
    t.change({ title: "refused" });
    await vi.runAllTimersAsync();
    expect(callback).not.toHaveBeenCalled();
    expect(onError).toHaveBeenCalledOnce();
    expect(onError.mock.calls[0]![0]).toBeInstanceOf(LivePreviewError);
    expect(onError.mock.calls[0]![0].status).toBe(403);
    status = 200;
    t.change({ title: "taken" });
    await vi.runAllTimersAsync();
    expect(callback).toHaveBeenCalledExactlyOnceWith({ id: "p1", title: "taken" });
  });

  it("reports a network failure and a message naming no document, but not a 401", async () => {
    let answer = (_: Call): Promise<Response> => Promise.reject(new TypeError("Failed to fetch"));
    const t = setup((call) => answer(call));
    const onError = vi.fn();
    subscribe({ callback: () => {}, onError, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_one");
    t.change({ title: "x" });
    await vi.runAllTimersAsync();
    expect(onError).toHaveBeenCalledExactlyOnceWith(new TypeError("Failed to fetch"));

    t.post({ type: "tachyon-live-preview", data: {} });
    await vi.runAllTimersAsync();
    expect(onError).toHaveBeenCalledTimes(2);
    expect(String(onError.mock.calls[1]![0])).toMatch(/global, or a collection and an id/);

    answer = () => json({}, 401);
    t.change({ title: "y" });
    await vi.runAllTimersAsync();
    expect(onError).toHaveBeenCalledTimes(2);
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

  it("refuses to follow a redirect", async () => {
    const t = setup(echo);
    subscribe({ callback: () => {}, serverURL: SERVER, requestHandler: t.requestHandler });
    t.token("tcp_a_one");
    t.change({ title: "x" });
    await vi.runAllTimersAsync();
    expect(t.calls[0]!.init.redirect).toBe("error");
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
    await mergeData({ ...base, serverURL: SERVER, apiRoute: "/cms/v1/", global: "home" });
    await mergeData({ ...base, serverURL: SERVER, collection: "a b", id: "x/y?z#w" });
    expect(t.calls.map((c) => c.url)).toEqual([
      `${SERVER}/cms/v1/globals/home/live-preview`,
      `${SERVER}/api/a%20b/x%2Fy%3Fz%23w/live-preview`,
    ]);
  });

  it("refuses a route that would leave the server or climb out of the API", async () => {
    const t = setup(echo);
    const base = { token: "t", data: {}, requestHandler: t.requestHandler };
    for (const o of [
      { serverURL: SERVER, apiRoute: "api", global: "home" },
      { serverURL: SERVER, apiRoute: "//evil.example.com", global: "home" },
      { serverURL: `${SERVER}/cms`, global: "home" },
      { serverURL: "cms.example.com", global: "home" },
      { serverURL: SERVER, global: ".." },
      { serverURL: SERVER, collection: "..", id: "p1" },
      { serverURL: SERVER, collection: "posts", id: "." },
      { serverURL: SERVER, apiRoute: "/\\evil.example.com", global: "home" },
      // The parser would drop the tab and read `//evil.example.com`.
      { serverURL: SERVER, apiRoute: "/\t/evil.example.com", global: "home" },
      // A message's fields aren't type-checked; an array would stringify to `..`.
      { serverURL: SERVER, global: [".."] as unknown as string },
      { serverURL: SERVER, collection: [".."] as unknown as string, id: "p1" },
    ]) {
      await expect(mergeData({ ...base, ...o }), JSON.stringify(o)).rejects.toThrow();
    }
    expect(t.calls).toHaveLength(0);
  });

  it("throws the status of an error answer", async () => {
    const t = setup(() => json({ title: "Unauthorized" }, 401));
    const err = await mergeData({ serverURL: SERVER, token: "t", global: "home", data: {}, requestHandler: t.requestHandler }).catch((e) => e);
    expect(err).toBeInstanceOf(LivePreviewError);
    expect(err.status).toBe(401);
  });

  it("throws Retry-After with the status, in seconds, either form", async () => {
    const at = new Date(Date.now() + 30_000).toUTCString();
    for (const [header, seconds] of [["7", 7], [at, 30], ["soon", undefined]] as const) {
      const t = setup(() => Promise.resolve(new Response("{}", { status: 429, headers: { "retry-after": header } })));
      const err = await mergeData({ serverURL: SERVER, token: "t", global: "home", data: {}, requestHandler: t.requestHandler }).catch((e) => e);
      expect(err.status).toBe(429);
      expect(err.retryAfter, header).toBe(seconds);
    }
  });

  it("refuses a message naming no document", async () => {
    setup(echo);
    await expect(mergeData({ serverURL: SERVER, token: "t", data: {} })).rejects.toThrow(/global, or a collection and an id/);
  });
});

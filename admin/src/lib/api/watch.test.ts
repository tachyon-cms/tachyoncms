import { afterEach, beforeEach, expect, test, vi } from "vitest";

const fetchMock = vi.fn<typeof fetch>();
let api: typeof import("./client.ts");
let watch: typeof import("./watch.ts");
let signedOut: ReturnType<typeof vi.fn<(id: string | null) => void>>;
let doc: EventTarget & { visibilityState: string };

const answer = (status: number) =>
  new Response(status === 200 ? "{}" : null, {
    status,
    headers: { "content-type": status === 200 ? "application/json" : "application/problem+json" },
  });
const meCalls = () => fetchMock.mock.calls.filter(([url]) => url === "/api/auth/me").length;
const settle = () => new Promise((r) => setTimeout(r, 0));

beforeEach(async () => {
  vi.resetModules();
  doc = Object.assign(new EventTarget(), { visibilityState: "visible" });
  vi.stubGlobal("document", doc);
  vi.stubGlobal("fetch", fetchMock);
  api = await import("./client.ts");
  watch = await import("./watch.ts");
  signedOut = vi.fn<(id: string | null) => void>();
  watch.onMe(signedOut);
});
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

test("a 401 anywhere checks me", async () => {
  fetchMock.mockResolvedValueOnce(answer(401)).mockResolvedValueOnce(answer(401));
  await api.request("POST", "/api/posts", { json: {} }).catch(() => {});
  await settle();
  expect(meCalls()).toBe(1);
  expect(signedOut).toHaveBeenCalledExactlyOnceWith(null);
});

test("a 404 on something read before checks me; a 404 on something never read doesn't", async () => {
  fetchMock.mockResolvedValueOnce(answer(200)); // the first read
  await api.request("GET", "/api/posts/1");
  fetchMock.mockResolvedValueOnce(answer(404)); // never read
  await api.request("GET", "/api/posts/2").catch(() => {});
  await settle();
  expect(meCalls()).toBe(0);
  fetchMock.mockResolvedValueOnce(answer(404)).mockResolvedValueOnce(answer(401));
  await api.request("GET", "/api/posts/1").catch(() => {});
  await settle();
  expect(meCalls()).toBe(1);
  expect(signedOut).toHaveBeenCalledExactlyOnceWith(null);
});

test("a 403 on a key noted by hand checks me", async () => {
  watch.noteRead("/api/globals/settings");
  fetchMock.mockResolvedValueOnce(answer(403)).mockResolvedValueOnce(answer(200));
  await api.request("PATCH", "/api/globals/settings", { json: {} }).catch(() => {});
  await settle();
  expect(meCalls()).toBe(1);
});

test("focus checks me at most once a minute", async () => {
  vi.useFakeTimers({ toFake: ["Date"] });
  fetchMock.mockImplementation(async () => answer(200));
  const focus = async () => {
    doc.dispatchEvent(new Event("visibilitychange"));
    await settle();
  };
  await focus();
  await focus();
  expect(meCalls()).toBe(1);
  vi.setSystemTime(Date.now() + 59_000);
  await focus();
  expect(meCalls()).toBe(1);
  vi.setSystemTime(Date.now() + 2_000);
  await focus();
  expect(meCalls()).toBe(2);
  doc.visibilityState = "hidden";
  vi.setSystemTime(Date.now() + 61_000);
  await focus();
  expect(meCalls()).toBe(2);
});

test("me's 200 reports who is signed in; no answer reports nothing", async () => {
  fetchMock.mockResolvedValueOnce(answer(401)).mockResolvedValueOnce(answer(200));
  await api.request("DELETE", "/api/posts/1").catch(() => {});
  await settle();
  expect(meCalls()).toBe(1);
  expect(signedOut).not.toHaveBeenCalledWith(null);
  fetchMock
    .mockResolvedValueOnce(answer(401))
    .mockResolvedValueOnce(new Response('{"id":"u2","role":"editor"}', { status: 200, headers: { "content-type": "application/json" } }));
  await api.request("DELETE", "/api/posts/1").catch(() => {});
  await settle();
  expect(signedOut).toHaveBeenLastCalledWith("u2", { id: "u2", role: "editor" });
  signedOut.mockClear();
  fetchMock.mockResolvedValueOnce(answer(401)).mockRejectedValueOnce(new TypeError("offline"));
  await api.request("GET", "/api/posts").catch(() => {});
  await settle();
  expect(signedOut).not.toHaveBeenCalled();
});

test("a 401 from another auth route checks me", async () => {
  fetchMock.mockResolvedValueOnce(answer(401)).mockResolvedValueOnce(answer(401));
  await api.request("POST", "/api/auth/password", { json: {} }).catch(() => {});
  await settle();
  expect(meCalls()).toBe(1);
  expect(signedOut).toHaveBeenCalledExactlyOnceWith(null);
});

test("a 404 on a document whose collection was listed checks me", async () => {
  fetchMock.mockResolvedValueOnce(answer(200));
  await api.request("GET", "/api/posts", { query: { limit: 10 } });
  fetchMock.mockResolvedValueOnce(answer(404)).mockResolvedValueOnce(answer(200));
  await api.request("GET", "/api/posts/9").catch(() => {});
  await settle();
  expect(meCalls()).toBe(1);
});

test("a refused sign-in doesn't check me", async () => {
  fetchMock.mockResolvedValueOnce(answer(401));
  await api.request("POST", "/api/auth/login", { json: {} }).catch(() => {});
  await settle();
  expect(meCalls()).toBe(0);
});

test("checkMe hands listeners the role and abilities", async () => {
  const me = { id: "u1", role: "editor", abilities: { content: "own", schemas: false, users: true } };
  fetchMock.mockResolvedValueOnce(new Response(JSON.stringify(me), { status: 200, headers: { "content-type": "application/json" } }));
  expect(await watch.checkMe()).toBe("u1");
  expect(signedOut).toHaveBeenCalledExactlyOnceWith("u1", me);
});

test.each([
  ["no role", { id: "u1" }],
  ["a role that isn't a string", { id: "u1", role: 3 }],
  ["abilities that aren't an object", { id: "u1", role: "editor", abilities: "all" }],
  ["null abilities", { id: "u1", role: "editor", abilities: null }],
  ["an array", ["u1"]],
  ["null", null],
])("a malformed me answer (%s) is no answer", async (_, body) => {
  fetchMock.mockResolvedValueOnce(new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } }));
  expect(await watch.checkMe()).toBeUndefined();
  expect(signedOut).not.toHaveBeenCalled();
});

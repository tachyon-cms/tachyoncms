import { afterEach, beforeEach, expect, test, vi } from "vitest";

const fetchMock = vi.fn<typeof fetch>();
const answer = (status: number, body: unknown = {}, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": status < 300 ? "application/json" : "application/problem+json", ...headers },
  });

let load: (url: string) => Promise<unknown>;

beforeEach(async () => {
  vi.resetModules();
  vi.stubGlobal("fetch", fetchMock);
  vi.stubGlobal("location", { origin: "https://cms.test" });
  vi.stubGlobal("window", { location }); // redirect() checks the target against window.location
  const mod = await import("./+layout.ts");
  // The load reads only `url`.
  load = (url) => (mod.load as (e: { url: URL }) => Promise<unknown>)({ url: new URL(url, "https://cms.test") });
});
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

const signedIn = () =>
  fetchMock
    .mockResolvedValueOnce(answer(200, { needed: false, publicUrl: "https://cms.test" }))
    .mockResolvedValueOnce(answer(200, { id: "u1", email: "ann@example.com" }))
    .mockResolvedValueOnce(answer(200, { collections: {}, globals: {} }))
    .mockResolvedValueOnce(answer(200, { docs: [] }));
const redirected = (p: Promise<unknown>) => p.then(() => undefined, (e: { location?: string }) => e.location);

test.each(["/admin/sign-in", "/admin/sign-in/"])("signed in, %s goes to next", async (path) => {
  signedIn();
  expect(await redirected(load(`${path}?next=%2Fadmin%2Fx%2F`))).toBe("/admin/x/");
});

test.each(["/admin/setup", "/admin/setup/"])("setup done, %s goes to sign-in", async (path) => {
  signedIn();
  expect(await redirected(load(path))).toBe("/admin/sign-in/");
});

test("setup needed: every path goes to setup, setup itself stays", async () => {
  fetchMock.mockResolvedValue(answer(200, { needed: true, publicUrl: "https://cms.test" }));
  expect(await redirected(load("/admin/collections/posts/"))).toBe("/admin/setup/");
  expect(await redirected(load("/admin/setup"))).toBeUndefined();
  expect(fetchMock).toHaveBeenCalledOnce(); // nothing asks me before the first Admin exists
});

test("signed out, a screen goes to sign-in with next", async () => {
  fetchMock
    .mockResolvedValueOnce(answer(200, { needed: false, publicUrl: "https://cms.test" }))
    .mockResolvedValueOnce(answer(401));
  expect(await redirected(load("/admin/collections/posts/?page=2"))).toBe(
    "/admin/sign-in/?next=%2Fadmin%2Fcollections%2Fposts%2F%3Fpage%3D2",
  );
});

test.each([
  ["no answer", () => Promise.reject(new TypeError("offline")), "The server didn't answer."],
  ["busy", () => Promise.resolve(answer(503, { title: "Busy", requestId: "r1" }, { "retry-after": "30" })), "try again in 30 seconds"],
  ["a 500", () => Promise.resolve(answer(500, { title: "Internal Server Error", requestId: "r2" })), "Internal Server Error"],
])("a first load that fails (%s) shows the error, not a redirect", async (_, fail, words) => {
  fetchMock.mockImplementationOnce(fail);
  const data = (await load("/admin/")) as { bootError: { text: string } };
  expect(data.bootError.text).toContain(words);
});

import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { heldRequest, type Schema, session, signOut } from "#lib/session.svelte.ts";
import { sendFile } from "#lib/media/upload.ts";
import { createLock, lockHeaders, lockSeconds, type LockEvent } from "./lock.ts";

vi.mock("#lib/session.svelte.ts", async (load) => {
  const real = await load<typeof import("#lib/session.svelte.ts")>();
  return { ...real, heldRequest: vi.fn(real.heldRequest) };
});

const PATH = "/api/posts/d1";
type Answer = { status: number; body?: unknown; headers?: Record<string, string> };
let answers: Answer[];
let fetchMock: ReturnType<typeof vi.fn>;

const ok = (lockToken: string, until = "2026-12-24T12:05:00Z"): Answer => ({ status: 200, body: { lockToken, until } });
const problem = (status: number, body: Record<string, unknown>, headers: Record<string, string> = {}): Answer => ({ status, body, headers });

beforeEach(() => {
  vi.useFakeTimers();
  answers = [];
  fetchMock = vi.fn(async (url: string) => {
    // A 401 makes the session watcher ask who is signed in; nobody is.
    if (url === "/api/auth/me") return new Response(null, { status: 401 });
    const a = answers.shift() ?? { status: 204 };
    const type = a.status >= 400 ? "application/problem+json" : "application/json";
    return new Response(a.body === undefined ? null : JSON.stringify(a.body), { status: a.status, headers: { "content-type": type, ...a.headers } });
  });
  vi.stubGlobal("fetch", fetchMock);
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const posts = () => fetchMock.mock.calls.filter(([, init]) => init.method === "POST");
const bodyOf = (call: unknown[]) => JSON.parse((call[1] as RequestInit).body as string);

function make(seconds = 300) {
  const events: LockEvent[] = [];
  const lock = createLock({ path: PATH, seconds, me: "u1", on: (e) => events.push(e) });
  return { lock, events };
}

test("a take holds and renews every third of the duration while active", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"), ok("tck_a"));
  expect(await lock.take()).toEqual({ kind: "held", until: "2026-12-24T12:05:00Z" });
  expect(bodyOf(posts()[0])).toEqual({});
  expect(fetchMock.mock.calls[0][0]).toBe(`${PATH}/lock`);
  await vi.advanceTimersByTimeAsync(10_000);
  lock.activity();
  await vi.advanceTimersByTimeAsync(89_999);
  expect(posts()).toHaveLength(1);
  await vi.advanceTimersByTimeAsync(1);
  expect(posts()).toHaveLength(2);
  expect(bodyOf(posts()[1])).toEqual({ lockToken: "tck_a" });
  await vi.advanceTimersByTimeAsync(100_000);
  expect(posts()).toHaveLength(2);
  expect(events.map((e) => e.kind)).toEqual(["held", "held"]);
  lock.stop();
});

test("a full duration without activity lapses, keeps the token, and the next key re-takes", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"));
  await lock.take();
  await vi.advanceTimersByTimeAsync(300_000);
  expect(events.at(-1)).toEqual({ kind: "lapsed" });
  expect(posts()).toHaveLength(1);
  expect(lock.headers()["tachyon-lock-token"]).toBe("tck_a");
  // Lapsed: no more ticks.
  await vi.advanceTimersByTimeAsync(1_000_000);
  expect(posts()).toHaveLength(1);
  // The row expired at the server, so the re-take answers a new token: a plain new take.
  answers.push(ok("tck_b"));
  lock.activity();
  lock.activity();
  await vi.advanceTimersByTimeAsync(0);
  expect(posts()).toHaveLength(2);
  expect(bodyOf(posts()[1])).toEqual({ lockToken: "tck_a" });
  expect(events.at(-1)).toMatchObject({ kind: "held" });
  expect(lock.headers()["tachyon-lock-token"]).toBe("tck_b");
  expect(fetchMock.mock.calls.some(([, init]) => init.method === "DELETE")).toBe(false);
  lock.stop();
});

test("a renew on schedule answered with a new token means the lock was lost, never held", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"), ok("tck_b"));
  await lock.take();
  lock.activity();
  await vi.advanceTimersByTimeAsync(100_000);
  expect(events.at(-1)).toEqual({ kind: "taken", by: { id: "", name: null } });
  expect(lock.headers()).toEqual({ "tachyon-if-not-locked": "true" });
  // The fresh take isn't kept: it is given back with its own token.
  const del = fetchMock.mock.calls.find(([, init]) => init.method === "DELETE");
  expect(del?.[1].headers).toEqual({ "tachyon-lock-token": "tck_b" });
  // Lost stays lost: showing the tab again doesn't quietly take it back.
  lock.visible(false);
  lock.visible(true);
  lock.activity();
  await vi.advanceTimersByTimeAsync(1_000_000);
  expect(posts()).toHaveLength(2);
  lock.stop();
});

test("a tab shown again within the duration that gets a new token has lost the lock", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"), ok("tck_b"));
  await lock.take();
  lock.visible(false);
  await vi.advanceTimersByTimeAsync(60_000);
  lock.visible(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(events.at(-1)).toMatchObject({ kind: "taken" });
  lock.stop();
});

test("a tab hidden past the duration that gets a new token simply holds it", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"), ok("tck_b"));
  await lock.take();
  lock.visible(false);
  await vi.advanceTimersByTimeAsync(300_000);
  lock.visible(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(events.at(-1)).toMatchObject({ kind: "held" });
  expect(lock.headers()["tachyon-lock-token"]).toBe("tck_b");
  lock.stop();
});

test("a renew after a quiet two thirds that gets a new token holds it", async () => {
  // The timer restarts at each answer, so ticks fall a whole duration after the stamp; any
  // drift between timer and clock (a tick a little early, a slewed clock) lands just short.
  let drift = 0;
  const events: LockEvent[] = [];
  const lock = createLock({ path: PATH, seconds: 300, me: "u1", on: (e) => events.push(e), now: () => Date.now() - drift });
  answers.push(ok("tck_a"), ok("tck_b"));
  await lock.take();
  await vi.advanceTimersByTimeAsync(250_000);
  lock.activity();
  drift = 2_000;
  // The 300 s tick reads 298 s since the stamp, and the row has expired: a new token.
  await vi.advanceTimersByTimeAsync(50_000);
  expect(posts()).toHaveLength(2);
  expect(events.at(-1)).toMatchObject({ kind: "held" });
  expect(lock.headers()["tachyon-lock-token"]).toBe("tck_b");
  lock.stop();
});

test("a clock that went back counts as a lapse, never a takeover", async () => {
  let clock = 1_000_000;
  const events: LockEvent[] = [];
  const lock = createLock({ path: PATH, seconds: 300, me: "u1", on: (e) => events.push(e), now: () => clock });
  answers.push(ok("tck_a"), ok("tck_b"));
  await lock.take();
  clock = 0;
  lock.visible(false);
  lock.visible(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(events.at(-1)).toMatchObject({ kind: "held" });
  expect(lock.headers()["tachyon-lock-token"]).toBe("tck_b");
  lock.stop();
});

test("a take after a release starts afresh", async () => {
  const { lock } = make();
  answers.push(ok("tck_a"));
  await lock.take();
  answers.push(ok("tck_a"));
  lock.visible(true);
  lock.release(true);
  answers.push(ok("tck_c"));
  expect(await lock.take()).toMatchObject({ kind: "held" });
  expect(lock.headers()["tachyon-lock-token"]).toBe("tck_c");
  lock.stop();
});

test("takes and renews are held over a re-sign-in, as every other call is", async () => {
  const { lock } = make();
  answers.push(ok("tck_a"), ok("tck_a"));
  await lock.take();
  lock.activity();
  await vi.advanceTimersByTimeAsync(100_000);
  expect(vi.mocked(heldRequest).mock.calls.slice(-2)).toEqual([
    ["POST", `${PATH}/lock`, { json: {}, timeout: 15_000 }],
    ["POST", `${PATH}/lock`, { json: { lockToken: "tck_a" }, timeout: 15_000 }],
  ]);
  lock.stop();
});

test("a renew refused 401 with nobody to hold it for emits nothing and keeps renewing", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"), problem(401, { title: "Sign in" }), ok("tck_a"));
  await lock.take();
  lock.activity();
  await vi.advanceTimersByTimeAsync(100_000);
  expect(events.map((e) => e.kind)).toEqual(["held"]);
  lock.activity();
  await vi.advanceTimersByTimeAsync(100_000);
  expect(posts()).toHaveLength(3);
  expect(bodyOf(posts()[2])).toEqual({ lockToken: "tck_a" });
  expect(events.map((e) => e.kind)).toEqual(["held", "held"]);
  lock.stop();
});

test("a hidden tab stops renewing; showing it re-takes", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"), ok("tck_a"));
  await lock.take();
  lock.visible(false);
  lock.activity();
  await vi.advanceTimersByTimeAsync(250_000);
  expect(posts()).toHaveLength(1);
  lock.visible(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(posts()).toHaveLength(2);
  expect(bodyOf(posts()[1])).toEqual({ lockToken: "tck_a" });
  expect(events.at(-1)).toMatchObject({ kind: "held" });
  lock.stop();
});

test("409 locked names the holder, says when it's you, and when it's a re-take", async () => {
  const locked = (id: string) =>
    problem(409, { code: "locked", lockedBy: { id, name: "Ana" }, since: "s", lastActive: "2026-12-24T12:00:00Z" });
  const { lock } = make();
  answers.push(locked("u2"));
  expect(await lock.take()).toEqual({ kind: "locked", by: { id: "u2", name: "Ana" }, lastActive: "2026-12-24T12:00:00Z", self: false, retake: false });
  expect(lock.headers()).toEqual({ "tachyon-if-not-locked": "true" });
  answers.push(locked("u1"));
  expect(await lock.take()).toMatchObject({ self: true, retake: false });
  answers.push(ok("tck_a"), locked("u2"));
  await lock.take();
  expect(await lock.take()).toMatchObject({ kind: "locked", retake: true });
  expect(lock.headers()["tachyon-lock-token"]).toBeUndefined();
  lock.stop();
});

test("a renew answering lock_taken emits taken and stops", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"), problem(409, { code: "lock_taken", takenBy: { id: "u2", name: "Ana" } }));
  await lock.take();
  lock.activity();
  await vi.advanceTimersByTimeAsync(100_000);
  expect(events.at(-1)).toEqual({ kind: "taken", by: { id: "u2", name: "Ana" } });
  expect(lock.headers()).toEqual({ "tachyon-if-not-locked": "true" });
  lock.activity();
  await vi.advanceTimersByTimeAsync(1_000_000);
  expect(posts()).toHaveLength(2);
  lock.stop();
});

test("a write's 423 emits taken and stops renewing", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"));
  await lock.take();
  lock.taken({ id: "u2", name: null });
  expect(events.at(-1)).toEqual({ kind: "taken", by: { id: "u2", name: null } });
  lock.activity();
  await vi.advanceTimersByTimeAsync(1_000_000);
  expect(posts()).toHaveLength(1);
  lock.stop();
});

test("locking off and a refused take are told apart", async () => {
  const { lock } = make();
  answers.push(problem(404, { code: "locking_off" }), problem(404, {}), problem(403, {}));
  expect(await lock.take()).toEqual({ kind: "off" });
  expect(await lock.take()).toEqual({ kind: "refused" });
  expect(await lock.take()).toEqual({ kind: "refused" });
  lock.stop();
});

test("busy is retried after Retry-After", async () => {
  const { lock } = make();
  answers.push(problem(503, { code: "busy" }, { "retry-after": "1" }), ok("tck_a"));
  const took = lock.take();
  await vi.advanceTimersByTimeAsync(999);
  expect(posts()).toHaveLength(1);
  await vi.advanceTimersByTimeAsync(1);
  expect(posts()).toHaveLength(2);
  expect(await took).toMatchObject({ kind: "held" });
  lock.stop();
});

test("busy without Retry-After waits one second", async () => {
  const { lock } = make();
  answers.push(problem(503, { code: "busy" }), ok("tck_a"));
  const took = lock.take();
  await vi.advanceTimersByTimeAsync(999);
  expect(posts()).toHaveLength(1);
  await vi.advanceTimersByTimeAsync(1);
  expect(await took).toMatchObject({ kind: "held" });
  lock.stop();
});

test("busy retries end when the lock stops", async () => {
  const { lock, events } = make();
  for (let i = 0; i < 6; i++) answers.push(problem(503, { code: "busy" }, { "retry-after": "1" }));
  const took = lock.take();
  await vi.advanceTimersByTimeAsync(0);
  lock.stop();
  await vi.advanceTimersByTimeAsync(10_000);
  expect(await took).toEqual({ kind: "refused" });
  expect(posts()).toHaveLength(1);
  expect(events).toEqual([]);
});

test("overlapping takes send one request", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"));
  await lock.take();
  await vi.advanceTimersByTimeAsync(300_000);
  answers.push(ok("tck_b"));
  lock.visible(true);
  lock.activity();
  const explicit = lock.take();
  await vi.advanceTimersByTimeAsync(0);
  expect(posts()).toHaveLength(2);
  expect(await explicit).toMatchObject({ kind: "held" });
  expect(events.map((e) => e.kind)).toEqual(["held", "lapsed", "held"]);
  lock.stop();
});

test("a takeover waits for a take on its way, then goes", async () => {
  const { lock } = make();
  answers.push(problem(409, { code: "locked", lockedBy: { id: "u2", name: "Ana" }, since: "s", lastActive: "l" }), ok("tck_a"));
  const first = lock.take();
  const over = lock.take(true);
  expect(await first).toMatchObject({ kind: "locked" });
  expect(await over).toMatchObject({ kind: "held" });
  expect(bodyOf(posts()[1])).toEqual({ takeOver: true });
  lock.stop();
});

test("a release while a renew is on its way isn't undone", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"));
  await lock.take();
  answers.push(ok("tck_a"));
  lock.activity();
  await vi.advanceTimersByTimeAsync(100_000 - 1);
  // The tick fires and its POST is sent; release before its answer is read.
  vi.advanceTimersByTime(1);
  lock.release(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(lock.headers()).toEqual({ "tachyon-if-not-locked": "true" });
  const dels = fetchMock.mock.calls.filter(([, init]) => init.method === "DELETE");
  expect(dels.map(([, init]) => init.headers)).toEqual([{ "tachyon-lock-token": "tck_a" }, { "tachyon-lock-token": "tck_a" }]);
  expect(events.map((e) => e.kind)).toEqual(["held"]);
  await vi.advanceTimersByTimeAsync(1_000_000);
  expect(posts()).toHaveLength(2);
  lock.stop();
});

test("busy gives up after five retries", async () => {
  const { lock } = make();
  for (let i = 0; i < 6; i++) answers.push(problem(503, { code: "busy" }, { "retry-after": "1" }));
  const took = lock.take().catch((e: unknown) => e);
  await vi.advanceTimersByTimeAsync(10_000);
  expect(await took).toMatchObject({ status: 503, code: "busy" });
  expect(posts()).toHaveLength(6);
  lock.stop();
});

test("release sends the token with keepalive and forgets it", async () => {
  const { lock } = make();
  answers.push(ok("tck_a"));
  await lock.take();
  lock.release(true);
  const [url, init] = fetchMock.mock.calls[1];
  expect(url).toBe(`${PATH}/lock`);
  expect(init).toMatchObject({ method: "DELETE", keepalive: true, credentials: "same-origin", redirect: "error", headers: { "tachyon-lock-token": "tck_a" } });
  expect(lock.headers()).toEqual({ "tachyon-if-not-locked": "true" });
  lock.release(true);
  expect(fetchMock).toHaveBeenCalledTimes(2);
  // Nothing left to renew.
  lock.activity();
  await vi.advanceTimersByTimeAsync(1_000_000);
  expect(fetchMock).toHaveBeenCalledTimes(2);
  lock.stop();
});

test("signing out releases the lock first, while the cookie still holds", async () => {
  const { lock } = make();
  answers.push(ok("tck_a"));
  await lock.take();
  vi.stubGlobal("location", { replace: vi.fn() });
  await signOut();
  const sent = fetchMock.mock.calls.slice(1).map(([u, init]) => `${init.method} ${u}`);
  expect(sent).toEqual([`DELETE ${PATH}/lock`, "POST /api/auth/logout"]);
  expect(lock.headers()).toEqual({ "tachyon-if-not-locked": "true" });
  lock.stop();
  // Without a lock, signing out sends only the sign-out.
  fetchMock.mockClear();
  await signOut();
  expect(fetchMock.mock.calls.map(([u, init]) => `${init.method} ${u}`)).toEqual(["POST /api/auth/logout"]);
});

test("a failed release is ignored", async () => {
  const { lock } = make();
  answers.push(ok("tck_a"));
  await lock.take();
  fetchMock.mockRejectedValueOnce(new TypeError("offline"));
  lock.release();
  await vi.advanceTimersByTimeAsync(0);
  expect(lock.headers()).toEqual({ "tachyon-if-not-locked": "true" });
  lock.stop();
});

test("headers carry the token only while held", async () => {
  const { lock } = make();
  expect(lock.headers()).toEqual({ "tachyon-if-not-locked": "true" });
  answers.push(ok("tck_a"));
  await lock.take();
  expect(lock.headers()).toEqual({ "tachyon-if-not-locked": "true", "tachyon-lock-token": "tck_a" });
  lock.stop();
});

test("a stopped lock emits nothing for an answer still on its way", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"));
  const took = lock.take();
  lock.stop();
  expect(await took).toEqual({ kind: "refused" });
  await vi.advanceTimersByTimeAsync(1_000_000);
  expect(events).toEqual([]);
  expect(posts()).toHaveLength(1);
  // The late token is given back.
  const del = fetchMock.mock.calls.find(([, init]) => init.method === "DELETE");
  expect(del?.[1].headers).toEqual({ "tachyon-lock-token": "tck_a" });
});

test("lockSeconds reads the schema", () => {
  const s = (o: Partial<Schema>): Schema => ({ slug: "posts", fields: [], ...o });
  expect(lockSeconds(s({ lockDocuments: false }))).toBeNull();
  expect(lockSeconds(s({ slug: "users" }))).toBeNull();
  expect(lockSeconds(s({ slug: "folders" }))).toBeNull();
  expect(lockSeconds(s({ slug: "hero", kind: "block" }))).toBeNull();
  expect(lockSeconds(s({ lockDocuments: { duration: 600 } }))).toBe(600);
  expect(lockSeconds(s({ lockDocuments: true }))).toBe(300);
  expect(lockSeconds(s({}))).toBe(300);
});

test("stopping an old lock keeps the newer one's headers", async () => {
  const a = make().lock;
  const b = make().lock;
  answers.push(ok("tck_a"), ok("tck_b"));
  await a.take();
  await b.take();
  expect((await lockHeaders()())["tachyon-lock-token"]).toBe("tck_b");
  a.stop();
  expect((await lockHeaders()())["tachyon-lock-token"]).toBe("tck_b");
  b.stop();
  expect(await lockHeaders()()).toEqual({});
});

test("write headers come at once with no take on its way, and after the take answers with one", async () => {
  const { lock } = make();
  answers.push(ok("tck_a"));
  await lock.take();
  let headers: Record<string, string> | undefined;
  void lockHeaders()().then((h) => (headers = h));
  await vi.advanceTimersByTimeAsync(0);
  expect(headers?.["tachyon-lock-token"]).toBe("tck_a");
  // A renew whose answer is held back: the headers wait for it, then carry its token.
  let answer: (v: { lockToken: string; until: string }) => void = () => {};
  vi.mocked(heldRequest).mockImplementationOnce(() => new Promise((r) => (answer = r as typeof answer)));
  vi.setSystemTime(Date.now() + 250_000);
  const renewing = lock.take();
  headers = undefined;
  void lockHeaders()().then((h) => (headers = h));
  await vi.advanceTimersByTimeAsync(0);
  expect(headers).toBeUndefined();
  answer({ lockToken: "tck_n", until: "2026-12-24T12:15:00Z" });
  await renewing;
  await vi.advanceTimersByTimeAsync(0);
  expect(headers?.["tachyon-lock-token"]).toBe("tck_n");
  lock.stop();
});

test("a renew answering a new token long after it left (held over a re-sign-in) is a new take, not a takeover", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"));
  await lock.take();
  let answer: (v: { lockToken: string; until: string }) => void = () => {};
  vi.mocked(heldRequest).mockImplementationOnce(() => new Promise((r) => (answer = r as typeof answer)));
  // Sent fresh, answered after the row's duration.
  const renewing = lock.take();
  vi.setSystemTime(Date.now() + 400_000);
  answer({ lockToken: "tck_n", until: "2026-12-24T12:15:00Z" });
  expect(await renewing).toEqual({ kind: "held", until: "2026-12-24T12:15:00Z" });
  expect(events.map((e) => e.kind)).toEqual(["held", "held"]);
  expect(lock.headers()["tachyon-lock-token"]).toBe("tck_n");
  lock.stop();
});

/** A renew whose answer the test gives, standing for one held over a re-sign-in. */
function heldRenew() {
  let answer: (v: { lockToken: string; until: string }) => void = () => {};
  vi.mocked(heldRequest).mockImplementationOnce(() => new Promise((r) => (answer = r as typeof answer)));
  return (lockToken: string) => answer({ lockToken, until: "2026-12-24T12:15:00Z" });
}

test("a write waiting behind a held renew says it's waiting, and an abort ends the wait with nothing sent", async () => {
  const { lock } = make();
  answers.push(ok("tck_a"));
  await lock.take();
  const answer = heldRenew();
  void lock.take();
  session.expired = true;
  const ctl = new AbortController();
  const onHold = vi.fn();
  const headers = lockHeaders({ signal: ctl.signal, onHold });
  const sending = sendFile("posts", new File(["x"], "a.png"), {}, { onProgress: () => {}, signal: ctl.signal, onHold, id: "d1", headers });
  // The upload's request: never made.
  const xhr = vi.fn();
  vi.stubGlobal("XMLHttpRequest", xhr);
  await vi.advanceTimersByTimeAsync(0);
  expect(onHold).toHaveBeenCalled();
  ctl.abort();
  await expect(sending).rejects.toMatchObject({ name: "AbortError" });
  expect(xhr).not.toHaveBeenCalled();
  // Aborted before it waits: rejected at once.
  await expect(lockHeaders({ signal: ctl.signal })()).rejects.toMatchObject({ name: "AbortError" });
  session.expired = false;
  answer("tck_a");
  lock.stop();
});

test("a renew that never answers fails after its timeout, so writes waiting on it go on", async () => {
  const { lock, events } = make();
  answers.push(ok("tck_a"));
  await lock.take();
  // A connection that has died: nothing comes back until the request is aborted.
  fetchMock.mockImplementationOnce((_u: string, init: RequestInit) => new Promise((_r, fail) => init.signal?.addEventListener("abort", () => fail(init.signal?.reason))));
  const renewing = lock.take();
  let headers: Record<string, string> | undefined;
  void lockHeaders()().then((h) => (headers = h));
  await vi.advanceTimersByTimeAsync(14_999);
  expect(headers).toBeUndefined();
  await vi.advanceTimersByTimeAsync(1);
  await expect(renewing).rejects.toMatchObject({ status: 0 });
  await vi.advanceTimersByTimeAsync(0);
  // As any renew that fails outright: the lock keeps its token and tries again at the next tick.
  expect(headers?.["tachyon-lock-token"]).toBe("tck_a");
  expect(events.map((e) => e.kind)).toEqual(["held"]);
  lock.stop();
});

test("a write started on one document never carries the next one's token", async () => {
  const a = createLock({ path: "/api/posts/d1", seconds: 300, me: "u1", on: () => {} });
  answers.push(ok("tck_a"));
  await a.take();
  const answer = heldRenew();
  void a.take();
  const headers = lockHeaders();
  let sent: Record<string, string> | undefined;
  void headers().then((h) => (sent = h));
  // The screen moves to another document while the write waits.
  a.stop();
  const b = createLock({ path: "/api/posts/d2", seconds: 300, me: "u1", on: () => {} });
  answers.push(ok("tck_b"));
  await b.take();
  answer("tck_a");
  await vi.advanceTimersByTimeAsync(0);
  expect(sent).toEqual({});
  b.stop();
});

test("a first take that timed out but landed: the next take finds the lock in your name and takes it back without the other-tab dialog", async () => {
  const { lock, events } = make();
  const dead = () => fetchMock.mockImplementationOnce((_u: string, init: RequestInit) => new Promise((_r, fail) => init.signal?.addEventListener("abort", () => fail(init.signal?.reason))));
  const mine = problem(409, { code: "locked", lockedBy: { id: "u1", name: "Ann" }, lastActive: "2026-12-24T12:00:00Z" });
  dead();
  const first = lock.take();
  first.catch(() => {});
  await vi.advanceTimersByTimeAsync(15_000);
  await expect(first).rejects.toMatchObject({ status: 0 });
  answers.push(mine, ok("tck_b"));
  expect(await lock.take()).toEqual({ kind: "held", until: "2026-12-24T12:05:00Z" });
  expect(posts().slice(-2).map(bodyOf)).toEqual([{}, { takeOver: true }]);
  expect(events.map((e) => e.kind)).toEqual(["held"]);
  expect(lock.headers()["tachyon-lock-token"]).toBe("tck_b");
  lock.stop();
});

test("without an unanswered take, or held by someone else, a 409 still asks", async () => {
  const mine = problem(409, { code: "locked", lockedBy: { id: "u1", name: "Ann" }, lastActive: "2026-12-24T12:00:00Z" });
  const theirs = problem(409, { code: "locked", lockedBy: { id: "u2", name: "Ana" }, lastActive: "2026-12-24T12:00:00Z" });
  // Your other tab, on a plain first take: the dialog.
  const a = make();
  answers.push(mine);
  expect(await a.lock.take()).toMatchObject({ kind: "locked", self: true });
  a.lock.stop();
  // After an unanswered take, someone else's lock: the dialog, never a silent takeover.
  const b = make();
  fetchMock.mockRejectedValueOnce(new TypeError("offline"));
  await expect(b.lock.take()).rejects.toMatchObject({ status: 0 });
  answers.push(theirs);
  expect(await b.lock.take()).toMatchObject({ kind: "locked", self: false });
  expect(posts().map(bodyOf).some((x) => x.takeOver)).toBe(false);
  b.lock.stop();
});

test("only the take straight after an unanswered one is silent: after a release, or a retry that used it, a 409 naming you asks (P37)", async () => {
  const mine = () => problem(409, { code: "locked", lockedBy: { id: "u1", name: "Ann" }, lastActive: "2026-12-24T12:00:00Z" });
  // Released after the unanswered take: the next take asks.
  const a = make();
  fetchMock.mockRejectedValueOnce(new TypeError("offline"));
  await expect(a.lock.take()).rejects.toMatchObject({ status: 0 });
  void a.lock.release();
  answers.push(mine());
  expect(await a.lock.take()).toMatchObject({ kind: "locked", self: true });
  a.lock.stop();
  // A retry that failed on a server error used it up; the one after asks.
  const b = make();
  fetchMock.mockRejectedValueOnce(new TypeError("offline"));
  await expect(b.lock.take()).rejects.toMatchObject({ status: 0 });
  answers.push(problem(500, { title: "Server error" }));
  await expect(b.lock.take()).rejects.toMatchObject({ status: 500 });
  answers.push(mine());
  expect(await b.lock.take()).toMatchObject({ kind: "locked", self: true });
  expect(posts().map(bodyOf).some((x) => x.takeOver)).toBe(false);
  b.lock.stop();
});

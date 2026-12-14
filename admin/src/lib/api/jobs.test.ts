import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ApiError } from "./errors.ts";
import { follow, type JobState } from "./jobs.ts";

const fetchMock = vi.fn<typeof fetch>();
const job = (state: JobState, result: unknown = null) =>
  new Response(JSON.stringify({ id: "j1", kind: "schema_change", state, attempts: 1, runAt: "", finishedAt: null, result }), {
    status: 200,
    headers: { "content-type": "application/json" },
  });

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("fetch", fetchMock);
});
afterEach(() => {
  vi.useRealTimers();
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

/** Follows j1 to its end; the rejection, if any, is caught so a fake-timer run never leaves it unhandled. */
const run = <T>(opts?: Parameters<typeof follow>[1]) => {
  const p = follow<T>("j1", opts);
  return p.then((v) => ({ v }), (e: unknown) => ({ e }));
};

test("follow polls every second, then every 3 s", async () => {
  fetchMock.mockImplementation(async () => job("running"));
  void run();
  await vi.advanceTimersByTimeAsync(10_000);
  expect(fetchMock).toHaveBeenCalledTimes(10);
  expect(fetchMock.mock.calls[0][0]).toBe("/api/admin/jobs/j1");
  // The eleventh check waits 3 s, not 1.
  await vi.advanceTimersByTimeAsync(2_000);
  expect(fetchMock).toHaveBeenCalledTimes(10);
  await vi.advanceTimersByTimeAsync(7_000);
  expect(fetchMock).toHaveBeenCalledTimes(13);
});

test("follow resolves with the result when done", async () => {
  fetchMock.mockResolvedValueOnce(job("queued")).mockResolvedValueOnce(job("done", { schemaVersion: 4 }));
  const out = run();
  await vi.advanceTimersByTimeAsync(2_000);
  expect(await out).toEqual({ v: { schemaVersion: 4 } });
});

test("a failed job throws its problem as an ApiError", async () => {
  fetchMock.mockResolvedValueOnce(job("failed", { status: 409, problem: { title: "Confirm", code: "confirm", preview: { documents: 3 } } }));
  const out = run();
  await vi.advanceTimersByTimeAsync(1_000);
  const { e } = (await out) as { e: ApiError };
  expect(e).toBeInstanceOf(ApiError);
  expect(e).toMatchObject({ status: 409, title: "Confirm", code: "confirm", extra: { preview: { documents: 3 } } });
});

test("a job that ran out of attempts says so", async () => {
  const detail = "the job ran out of attempts; queue the change again";
  fetchMock.mockResolvedValueOnce(job("failed", { status: 500, problem: { type: "about:blank", title: "Internal server error", status: 500, detail } }));
  const out = run();
  await vi.advanceTimersByTimeAsync(1_000);
  const { e } = (await out) as { e: ApiError };
  expect(e).toMatchObject({ status: 500, detail, extra: {} });
  expect(e.message).toBe(detail);
});

test("a cancelled job with no result still throws a readable error", async () => {
  fetchMock.mockResolvedValueOnce(job("cancelled"));
  const out = run();
  await vi.advanceTimersByTimeAsync(1_000);
  const { e } = (await out) as { e: ApiError };
  expect(e).toMatchObject({ status: 500, title: "The job couldn't run; queue the change again" });
});

test("onState hears each new state once", async () => {
  for (const s of ["queued", "queued", "running", "done"] as const) fetchMock.mockResolvedValueOnce(job(s));
  const seen: JobState[] = [];
  const out = run({ onState: (s) => seen.push(s) });
  await vi.advanceTimersByTimeAsync(4_000);
  await out;
  expect(seen).toEqual(["queued", "running", "done"]);
});

test("aborting stops polling", async () => {
  fetchMock.mockImplementation(async () => job("running"));
  const stop = new AbortController();
  const out = run({ signal: stop.signal });
  await vi.advanceTimersByTimeAsync(2_000);
  expect(fetchMock).toHaveBeenCalledTimes(2);
  stop.abort();
  await vi.advanceTimersByTimeAsync(10_000);
  expect(fetchMock).toHaveBeenCalledTimes(2);
  expect(vi.getTimerCount()).toBe(0);
  const { e } = (await out) as { e: DOMException };
  expect(e.name).toBe("AbortError");
});

test("an already aborted signal sends nothing", async () => {
  const stop = new AbortController();
  stop.abort();
  const { e } = (await run({ signal: stop.signal })) as { e: DOMException };
  expect(e.name).toBe("AbortError");
  expect(vi.getTimerCount()).toBe(0);
  expect(fetchMock).not.toHaveBeenCalled();
});

test("a failed job's problem with no title gets the status's words", async () => {
  fetchMock.mockResolvedValueOnce(job("failed", { status: 409, problem: { title: null, code: "stale" } }));
  const out = run();
  await vi.advanceTimersByTimeAsync(1_000);
  const { e } = (await out) as { e: ApiError };
  expect(e).toMatchObject({ status: 409, code: "stale" });
  expect(e.title).toContain("409");
});

test("a poll that gets no answer is tried again, not taken as the end", async () => {
  fetchMock.mockRejectedValueOnce(new TypeError("Failed to fetch")).mockResolvedValueOnce(job("done", { ok: 1 }));
  const p = run();
  await vi.advanceTimersByTimeAsync(2000);
  expect(await p).toEqual({ v: { ok: 1 } });
});

test("a job that's gone reads as one that couldn't run, not as a missing page", async () => {
  fetchMock.mockImplementation(async () => new Response(JSON.stringify({ title: "Not Found", status: 404 }), { status: 404, headers: { "content-type": "application/problem+json" } }));
  const p = run();
  await vi.advanceTimersByTimeAsync(1000);
  const { e } = (await p) as { e: ApiError };
  expect(e).toBeInstanceOf(ApiError);
  expect([e.status, e.title]).toEqual([500, "The job couldn't run; queue the change again"]);
});

test("onState hears the job itself, for when it started", async () => {
  fetchMock.mockResolvedValueOnce(job("done"));
  const heard = vi.fn();
  const p = run({ onState: heard });
  await vi.advanceTimersByTimeAsync(1000);
  await p;
  expect(heard.mock.calls[0][1]).toMatchObject({ id: "j1", state: "done" });
});

import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { cancelJob, countJobs, listJobs, retryJob } from "./api.ts";
import { jobErrorText, kindLabel, refusalText } from "./labels.ts";

const fetchMock = vi.fn<typeof fetch>();
const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });

beforeEach(() => vi.stubGlobal("fetch", fetchMock));
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

test("listJobs sends the filters and limit=0 counts", async () => {
  const page = { docs: [], totalDocs: 0, page: 2, limit: 20, hasNextPage: false };
  fetchMock.mockResolvedValueOnce(answer(page));
  expect(await listJobs({ state: "failed", kind: "publish", page: 2, limit: 20, since: undefined })).toEqual(page);
  // Left-out filters aren't sent.
  expect(String(fetchMock.mock.calls[0][0])).toBe("/api/admin/jobs?state=failed&kind=publish&page=2&limit=20");
  fetchMock.mockResolvedValueOnce(answer({ totalDocs: 3 }));
  expect(await countJobs({ state: "failed", since: "2026-12-20T00:00:00Z", after: "j9" })).toBe(3);
  expect(String(fetchMock.mock.calls[1][0])).toBe("/api/admin/jobs?state=failed&since=2026-12-20T00%3A00%3A00Z&after=j9&limit=0");
});

test("an unknown kind shows its raw name, an unknown code the fallback", () => {
  expect(kindLabel("publish")).toBe("Scheduled publish");
  expect(kindLabel("schema_preview")).toBe("Content type preview");
  expect(kindLabel("reindex_search")).toBe("reindex_search");
  // An inherited name isn't a kind.
  expect(kindLabel("toString")).toBe("toString");
  expect(jobErrorText("lease_lost")).toBe("The server stopped while it ran.");
  expect(jobErrorText("from_a_newer_server")).toBe("It failed for a reason this admin doesn't know yet.");
});

test("retryJob and cancelJob post to the job and answer its row", async () => {
  const row = { id: "j1", state: "queued" };
  fetchMock.mockResolvedValueOnce(answer(row)).mockResolvedValueOnce(answer(row));
  expect(await retryJob("j1")).toEqual(row);
  expect(await cancelJob("j/1")).toEqual(row);
  expect(fetchMock.mock.calls.map(([url, init]) => [String(url), init?.method])).toEqual([
    ["/api/admin/jobs/j1/retry", "POST"],
    ["/api/admin/jobs/j%2F1/cancel", "POST"],
  ]);
});

test("every refusal code the server sends has a sentence; others none", () => {
  for (const code of ["not_failed", "not_retryable", "newer_pending", "running", "not_queued", "not_cancellable"]) expect(refusalText(code)).toMatch(/^[A-Z].+\.$/);
  expect(refusalText("from_a_newer_server")).toBeUndefined();
  expect(refusalText("toString")).toBeUndefined();
});

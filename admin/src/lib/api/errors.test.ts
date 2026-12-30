import { expect, test } from "vitest";
import { problemError, toApiError } from "./errors.ts";

const headers = (h: Record<string, string>) => (name: string) => h[name.toLowerCase()] ?? null;

test("problem+json becomes ApiError with requestId", () => {
  const body = {
    title: "Invalid data",
    status: 400,
    detail: "Fix the fields shown.",
    requestId: "req-1",
    code: "stale",
    errors: [{ path: "title", message: "is required", extra: 1 }, { path: 2 }, "x", null],
  };
  const e = toApiError(400, headers({ "content-type": "application/problem+json" }), JSON.stringify(body));
  expect(e).toMatchObject({
    status: 400,
    title: "Invalid data",
    detail: "Fix the fields shown.",
    code: "stale",
    requestId: "req-1",
    errors: [{ path: "title", message: "is required" }],
  });
  expect(e.message).toBe("Fix the fields shown.");
});

test("a non-problem body becomes a generic ApiError with the status", () => {
  const e = toApiError(502, headers({ "content-type": "text/html", "x-request-id": "req-2" }), "<h1>Bad gateway</h1>");
  expect(e).toMatchObject({ status: 502, detail: "", errors: [], code: undefined, requestId: "req-2" });
  expect(e.title).toContain("502");
});

test("a broken problem body still becomes an ApiError", () => {
  const e = toApiError(500, headers({ "content-type": "application/problem+json" }), "{");
  expect(e.status).toBe(500);
  expect(e.title).toContain("500");
});

test("a 503 with Retry-After says how long to wait", () => {
  const e = toApiError(503, headers({ "content-type": "application/problem+json", "retry-after": "7" }), "{}");
  expect(e.detail).toBe("The server is busy; try again in 7 seconds");
  expect(e.extra.retryAfter).toBe(7);
});

test("a Retry-After that isn't a positive number of seconds gives no wait time", () => {
  for (const retry of ["0", "-3", "1.5", "Wed, 21 Oct 2026 07:28:00 GMT", ""]) {
    const e = toApiError(503, headers({ "content-type": "application/problem+json", "retry-after": retry }), '{"detail":"d"}');
    expect(e.detail).toBe("d");
  }
});

test("extra keys of a problem are kept", () => {
  const body = { title: "Confirm", status: 409, code: "confirm", preview: { documents: 3 }, requestId: "r", errors: [] };
  const e = toApiError(409, headers({ "content-type": "application/problem+json" }), JSON.stringify(body));
  expect(e.code).toBe("confirm");
  expect(e.extra).toEqual({ preview: { documents: 3 } });
});

test("a problem body that isn't an object is ignored", () => {
  for (const body of ['"Conflict"', '["a","b"]']) {
    const e = toApiError(409, headers({ "content-type": "application/problem+json" }), body);
    expect(e).toMatchObject({ status: 409, detail: "", extra: {} });
    expect(e.title).toContain("409");
  }
});

test("problemError keeps type and status out of extra", () => {
  const e = problemError(409, { type: "about:blank", status: 409, title: "Conflict", job: "j1" });
  expect(e).toMatchObject({ status: 409, title: "Conflict" });
  expect(e.extra).toEqual({ job: "j1" });
});

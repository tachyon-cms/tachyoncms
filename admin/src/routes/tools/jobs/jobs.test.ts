// @vitest-environment jsdom
// Tools › Jobs (spec D2, D5): what ran in the background, and what failed.
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import type { Job } from "#lib/jobs/api.ts";
import { page } from "../../test-page.svelte.ts";
import Jobs from "./+page.svelte";

vi.mock("$app/state", async () => ({ page: (await import("../../test-page.svelte.ts")).page }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
const job = (over: Partial<Job> & { id: string }): Job => ({
  kind: "publish",
  state: "done",
  attempts: 1,
  maxAttempts: 5,
  runAt: "2026-12-26T09:00:00Z",
  createdAt: "2026-12-25T09:00:00Z",
  finishedAt: "2026-12-26T09:00:01Z",
  document: { collection: "posts", id: "p1", title: "Hello" },
  createdBy: { id: "u1", email: "ann@example.com" },
  error: null,
  canRetry: false,
  canCancel: false,
  ...over,
});
const failedPublish = job({
  id: "j1",
  state: "failed",
  attempts: 2,
  error: {
    code: "invalid",
    problem: { title: "Validation failed", status: 422, code: "invalid", errors: [{ path: "title", message: "is required" }], hiddenErrors: 1 },
  },
  canRetry: true,
});
const sizes = job({ id: "j2", kind: "image_sizes", document: null, createdBy: null });
const queued = job({ id: "j3", state: "queued", attempts: 1, finishedAt: null, error: { code: "lease_lost" }, canCancel: true });

/** Answers the jobs routes from `jobs`; `recent` is how many failed in the last 7 days. */
const serve = (jobs: Job[], recent = jobs.filter((j) => j.state === "failed").length) =>
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      const q = new URL(url, "https://cms.test").searchParams;
      const docs = jobs.filter((j) => (!q.get("state") || j.state === q.get("state")) && (!q.get("kind") || j.kind === q.get("kind")));
      if (q.get("limit") === "0") return answer({ totalDocs: q.has("since") ? recent : docs.length });
      return answer({ docs, totalDocs: docs.length, page: 1, limit: 20, hasNextPage: false });
    }),
  );
const lists = () => vi.mocked(fetch).mock.calls.map((c) => String(c[0])).filter((u) => !u.includes("limit=0"));
let visibility: DocumentVisibilityState = "visible";

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
  vi.setSystemTime(new Date("2026-12-26T11:00:00Z"));
  visibility = "visible";
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => visibility });
  page.url = new URL("https://cms.test/admin/tools/jobs/");
  session.access = { collections: {}, globals: {}, schemas: false, users: true };
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  session.access = null;
});

test("opens on Failed when something failed this week", async () => {
  serve([failedPublish, sizes]);
  render(Jobs);
  const table = await vi.waitFor(() => screen.getByRole("table", { name: "Failed jobs" }));
  expect(lists()).toEqual(["/api/admin/jobs?state=failed&page=1&limit=20"]);
  expect(within(table).getAllByRole("row")).toHaveLength(2);
  const [, row] = within(table).getAllByRole("row");
  expect([...row.children].map((c) => c.textContent!.replace(/\s+/g, " ").trim())).toEqual([
    "Scheduled publish Hello Details Scheduled publish Hello",
    "Failed",
    "Failed 2h ago",
    "2 of 5",
    "ann@example.com",
  ]);
  expect(within(row).getByRole("link", { name: "Hello" }).getAttribute("href")).toBe("/admin/collections/posts/p1/");
  cleanup();
  // Nothing failed this week: All, even with an older failure on the list.
  serve([failedPublish, sizes], 0);
  render(Jobs);
  await vi.waitFor(() => screen.getByRole("table", { name: "All jobs" }));
  expect(lists().at(-1)).toBe("/api/admin/jobs?page=1&limit=20");
  expect(screen.getByRole("cell", { name: "The server" })).toBeTruthy();
});

test("status links carry their counts and aria-current", async () => {
  serve([failedPublish, sizes, queued]);
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=queued&kind=publish");
  render(Jobs);
  const nav = screen.getByRole("navigation", { name: "Job status" });
  await vi.waitFor(() => expect(within(nav).getByRole("link", { name: "All (3)" })).toBeTruthy());
  const links = within(nav).getAllByRole("link");
  expect(links.map((a) => a.textContent!.replace(/\s+/g, " ").trim())).toEqual(["All (3)", "Queued (1)", "Running (0)", "Failed (1)", "Done (1)", "Cancelled (0)"]);
  expect(links.filter((a) => a.getAttribute("aria-current") === "page").map((a) => a.textContent!.trim())).toEqual([expect.stringMatching(/^Queued/)]);
  // A status link keeps the kind and goes back to page 1.
  expect(links[3].getAttribute("href")).toBe("/admin/tools/jobs/?state=failed&kind=publish");
  expect(links[0].getAttribute("href")).toBe("/admin/tools/jobs/?state=all&kind=publish");
  expect(lists()).toEqual(["/api/admin/jobs?state=queued&kind=publish&page=1&limit=20"]);
  expect((screen.getByRole("combobox", { name: "Kind" }) as HTMLSelectElement).value).toBe("publish");
});

test("Details shows the error text, field errors and the hidden count", async () => {
  serve([failedPublish]);
  render(Jobs);
  const details = await vi.waitFor(() => screen.getByRole("button", { name: "Details Scheduled publish Hello" }));
  expect(details.getAttribute("aria-expanded")).toBe("false");
  await fireEvent.click(details);
  expect(details.getAttribute("aria-expanded")).toBe("true");
  const panel = document.getElementById(details.getAttribute("aria-controls")!)!;
  expect(panel.textContent).toContain("The document didn't pass its checks when the job ran.");
  expect(within(panel).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["title: is required"]);
  expect(panel.textContent).toContain("1 more problem is in a field you can't see.");
  expect(panel.textContent).toContain("Gave up after attempt 2.");
  await fireEvent.click(details);
  expect(details.getAttribute("aria-expanded")).toBe("false");
  expect(document.getElementById(details.getAttribute("aria-controls")!)).toBeNull();
});

test("polls while a row is queued and stops when hidden", async () => {
  serve([queued]);
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  await vi.waitFor(() => screen.getByRole("table", { name: "All jobs" }));
  expect(lists()).toHaveLength(1);
  await vi.advanceTimersByTimeAsync(5000);
  expect(lists()).toHaveLength(2);
  await vi.advanceTimersByTimeAsync(5000);
  expect(lists()).toHaveLength(3);
  visibility = "hidden";
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.advanceTimersByTimeAsync(20_000);
  expect(lists()).toHaveLength(3);
  // Shown again, it picks up where it left off.
  visibility = "visible";
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.advanceTimersByTimeAsync(5000);
  expect(lists()).toHaveLength(4);
  cleanup();
  // Nothing queued or running: nothing to wait for.
  serve([sizes]);
  render(Jobs);
  await vi.waitFor(() => screen.getByRole("table", { name: "All jobs" }));
  const before = lists().length;
  await vi.advanceTimersByTimeAsync(20_000);
  expect(lists()).toHaveLength(before);
});

test("a polled refresh keeps focus where it was", async () => {
  serve([queued, sizes]);
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  const details = await vi.waitFor(() => screen.getByRole("button", { name: "Details Scheduled publish Hello" }));
  await fireEvent.click(details);
  details.focus();
  await vi.advanceTimersByTimeAsync(5000);
  expect(lists()).toHaveLength(2);
  expect(document.activeElement).toBe(details);
  expect(details.getAttribute("aria-expanded")).toBe("true");
  // The queued line says when it tries again; no live region reads the table out.
  const panel = document.getElementById(details.getAttribute("aria-controls")!)!;
  expect(panel.textContent).toMatch(/Attempt 1 failed\. Trying again at .+\./);
  expect(document.querySelector("[role=status], [aria-live]")).toBeNull();
});

test("the empty state and the refused screen", async () => {
  serve([]);
  render(Jobs);
  await vi.waitFor(() => screen.getByText("No jobs yet. Scheduled publishing, image sizes and large content type changes run here."));
  expect(screen.queryByRole("table")).toBeNull();
  cleanup();
  // A failed read says so, with a way to try again.
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ title: "Down", status: 503, requestId: "r1" }), { status: 503, headers: { "content-type": "application/problem+json" } })));
  render(Jobs);
  await vi.waitFor(() => screen.getByRole("alert"));
  expect(screen.getByRole("alert").textContent).toContain("r1");
  serve([sizes]);
  await fireEvent.click(screen.getByRole("button", { name: "Try again" }));
  await vi.waitFor(() => screen.getByRole("table", { name: "All jobs" }));
  expect(screen.queryByRole("alert")).toBeNull();
  cleanup();
  vi.mocked(fetch).mockClear();
  session.access = { collections: {}, globals: {}, schemas: true, users: false };
  render(Jobs);
  await vi.waitFor(() => screen.getByText("You don't have permission to manage users."));
  expect(screen.getByRole("heading", { level: 1, name: "Jobs" })).toBeTruthy();
  expect(fetch).not.toHaveBeenCalled();
});

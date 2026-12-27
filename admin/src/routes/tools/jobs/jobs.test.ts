// @vitest-environment jsdom
// Tools › Jobs (spec D2, D5): what ran in the background, and what failed.
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { goto } from "$app/navigation";
import { session } from "#lib/session.svelte.ts";
import type { Job } from "#lib/jobs/api.ts";
import { failedCount } from "#lib/jobs/count.svelte.ts";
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
      const at = Number(q.get("page") ?? 1);
      return answer({ docs: docs.slice((at - 1) * 20, at * 20), totalDocs: docs.length, page: at, limit: 20, hasNextPage: false });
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
  // jsdom has no modal dialogs.
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
});
afterEach(() => {
  cleanup();
  vi.mocked(goto).mockClear();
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
    "Scheduled publish Hello Retry Scheduled publish Hello Details Scheduled publish Hello",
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
  // No creator: a system job or a removed user, so it claims neither.
  expect(screen.getByRole("cell", { name: "Not recorded" }).textContent).toBe("—Not recorded");
});

test("opening the Failed view marks its newest failure seen, and clears the bubble", async () => {
  localStorage.clear();
  session.me = { id: "u1", email: "ann@example.com", role: "admin" };
  failedCount.count = 2;
  const older = job({ id: "j0", state: "failed", canRetry: true });
  serve([failedPublish, older, sizes]);
  // A kind filter shows only some failures: nothing is marked.
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=failed&kind=image_sizes");
  render(Jobs);
  await vi.waitFor(() => screen.getByText("No jobs in this view."));
  expect(localStorage.getItem("tachyon.jobs.seen.u1")).toBeNull();
  cleanup();
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=failed");
  render(Jobs);
  await vi.waitFor(() => screen.getByRole("table", { name: "Failed jobs" }));
  // When it failed, too: the mark is that moment, so a retry of it can't undo it.
  expect(JSON.parse(localStorage.getItem("tachyon.jobs.seen.u1")!)).toEqual({ id: "j1", finishedAt: failedPublish.finishedAt });
  expect(failedCount.count).toBe(0);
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
  expect(panel.textContent).toContain("What it was changing didn't pass its checks when it ran.");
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
  expect(screen.getByRole("status").textContent).toBe("");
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
  await vi.waitFor(() => screen.getByText("You need permission to manage users to see jobs."));
  expect(screen.getByRole("heading", { level: 1, name: "Jobs" })).toBeTruthy();
  expect(fetch).not.toHaveBeenCalled();
});

/** Answers list reads only when `release` is called; counts at once. Keeps each request's signal. */
const hold = () => {
  const signals: AbortSignal[] = [];
  const waiting: (() => void)[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn((url: string, init?: RequestInit) => {
      signals.push(init!.signal!);
      if (url.includes("limit=0")) return Promise.resolve(answer({ totalDocs: 0 }));
      return new Promise<Response>((resolve) => waiting.push(() => resolve(answer({ docs: [sizes], totalDocs: 1, page: 1, limit: 20, hasNextPage: false }))));
    }),
  );
  return { signals, release: () => waiting.splice(0).forEach((f) => f()) };
};

test("a failed poll keeps the rows and focus, and says so above them", async () => {
  serve([queued]);
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  const details = await vi.waitFor(() => screen.getByRole("button", { name: "Details Scheduled publish Hello" }));
  details.focus();
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ title: "Down", status: 503, requestId: "r2" }), { status: 503, headers: { "content-type": "application/problem+json" } })));
  await vi.advanceTimersByTimeAsync(5000);
  expect(screen.getByRole("alert").textContent).toContain("r2");
  expect(screen.getByRole("table", { name: "All jobs" })).toBeTruthy();
  expect(document.activeElement).toBe(details);
  // No more polls while it says it failed, even when the tab is hidden and shown again.
  await vi.advanceTimersByTimeAsync(20_000);
  visibility = "hidden";
  document.dispatchEvent(new Event("visibilitychange"));
  visibility = "visible";
  document.dispatchEvent(new Event("visibilitychange"));
  await vi.advanceTimersByTimeAsync(20_000);
  expect(fetch).toHaveBeenCalledTimes(7);
  // A new view drops the old error with the old rows, before its own read lands.
  const { release } = hold();
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=queued");
  await vi.waitFor(() => expect(document.querySelector("[aria-busy=true]")).toBeTruthy());
  expect(screen.queryByRole("alert")).toBeNull();
  release();
  await vi.waitFor(() => screen.getByRole("table", { name: "Queued jobs" }));
});

test("a deferred job waits; it never claims attempt 0 failed", async () => {
  serve([job({ id: "j4", kind: "image_sizes", state: "queued", attempts: 0, finishedAt: null, error: { code: "busy" } })]);
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  await fireEvent.click(await vi.waitFor(() => screen.getByRole("button", { name: "Details Image sizes Hello" })));
  const panel = document.getElementById(screen.getByRole("button", { name: /^Details/ }).getAttribute("aria-controls")!)!;
  expect(panel.textContent).toContain("The server was too busy to run it.");
  expect(panel.textContent).toMatch(/Waiting to try again at .+\./);
  expect(panel.textContent).not.toMatch(/Attempt/);
});

test("an unknown state counts as none asked for, and the default looks back 7 days", async () => {
  serve([failedPublish]);
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=paused");
  render(Jobs);
  await vi.waitFor(() => screen.getByRole("table", { name: "Failed jobs" }));
  const recent = vi.mocked(fetch).mock.calls.map((c) => new URL(String(c[0]), "https://cms.test").searchParams).find((q) => q.has("since"))!;
  expect(recent.get("since")).toBe("2026-12-19T11:00:00.000Z");
  expect(recent.get("state")).toBe("failed");
  expect(screen.getByRole("link", { name: "Failed (1)" }).getAttribute("aria-current")).toBe("page");
});

test("a running job's When has no time: its due time isn't when it started", async () => {
  serve([job({ id: "j5", state: "running", finishedAt: null })]);
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  const table = await vi.waitFor(() => screen.getByRole("table", { name: "All jobs" }));
  const [, row] = within(table).getAllByRole("row");
  expect(row.children[2].textContent).toBe("Running");
});

test("losing access here puts focus on the heading", async () => {
  serve([failedPublish]);
  render(Jobs);
  (await vi.waitFor(() => screen.getByRole("button", { name: "Details Scheduled publish Hello" }))).focus();
  session.access = { collections: {}, globals: {}, schemas: false, users: false };
  await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1, name: "Jobs" })));
  expect(screen.getByText("You need permission to manage users to see jobs.")).toBeTruthy();
});

test("a filtered empty view isn't the empty install, and a page past the end goes back", async () => {
  serve([sizes]);
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all&kind=publish");
  render(Jobs);
  await vi.waitFor(() => screen.getByText("No jobs in this view."));
  cleanup();
  // Polling emptied page 2 of Queued: the last page with rows, kept out of history.
  serve([sizes]);
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all&page=3");
  render(Jobs);
  await vi.waitFor(() => expect(goto).toHaveBeenCalledWith("/admin/tools/jobs/?state=all", { replaceState: true }));
});

test("a new view shows no old rows while it loads, and drops the old read", async () => {
  const { signals, release } = hold();
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  release();
  await vi.waitFor(() => screen.getByRole("table", { name: "All jobs" }));
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=queued");
  await vi.waitFor(() => expect(screen.queryByRole("table")).toBeNull());
  expect(document.querySelector("[aria-busy=true]")).toBeTruthy();
  // A filter change before the first read lands aborts that read.
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=done");
  await vi.waitFor(() => expect(signals.at(-2)!.aborted).toBe(true));
});

test("leaving the screen aborts its reads and stops the poll", async () => {
  serve([queued]);
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  await vi.waitFor(() => screen.getByRole("table", { name: "All jobs" }));
  expect(vi.getTimerCount()).toBe(1);
  cleanup();
  expect(vi.getTimerCount()).toBe(0);
  const { signals } = hold();
  render(Jobs);
  await vi.waitFor(() => expect(signals.length).toBeGreaterThan(0));
  cleanup();
  expect(signals.every((s) => s.aborted)).toBe(true);
});

/** As `serve`, with each POST (a Retry or a Cancel) answered by `post`, which may change `jobs`. */
const serveActions = (jobs: Job[], post: (url: string) => Response | Promise<Response>) => {
  serve(jobs);
  const read = vi.mocked(fetch).getMockImplementation()!;
  vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => (init?.method === "POST" ? post(url) : read(url, init))));
};
const posts = () => vi.mocked(fetch).mock.calls.filter((c) => c[1]?.method === "POST").map((c) => String(c[0]));
const counts = () => vi.mocked(fetch).mock.calls.filter((c) => String(c[0]).includes("limit=0")).length;
const problem = (status: number, body: object) => new Response(JSON.stringify({ status, ...body }), { status, headers: { "content-type": "application/problem+json" } });
const conflict = (code: string, detail: string) => problem(409, { title: "Conflict", code, detail });
const rowOf = (name: string) => screen.getByRole("rowheader", { name: new RegExp(`^${name}`) }).closest("tr")!;
const retried = { ...failedPublish, state: "queued" as const, finishedAt: null, error: null, canRetry: false, canCancel: true };
const cancelled = { ...queued, state: "cancelled" as const, finishedAt: "2026-12-26T10:59:00Z", canCancel: false };
/** Presses the job's Retry with focus on it, as a keyboard would. */
const pressRetry = async (name = "Scheduled publish Hello") => {
  const retry = await vi.waitFor(() => screen.getByRole("button", { name: `Retry ${name}` }));
  retry.focus();
  await fireEvent.click(retry);
  return retry;
};

test("Retry announces and keeps focus on the row", async () => {
  const jobs = [failedPublish];
  serveActions(jobs, () => ((jobs[0] = retried), answer(retried)));
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  await vi.waitFor(() => expect(counts()).toBe(6));
  const listed = lists().length;
  await pressRetry();
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe("Retried. It runs next."));
  expect(posts()).toEqual(["/api/admin/jobs/j1/retry"]);
  const row = rowOf("Scheduled publish Hello");
  expect(row.children[1].textContent).toBe("Queued");
  // The button it pressed is gone with the failure; the row it was in keeps focus.
  expect(within(row).queryByRole("button", { name: /^Retry/ })).toBeNull();
  expect(within(row).getByRole("button", { name: "Cancel Scheduled publish Hello" })).toBeTruthy();
  expect(document.activeElement).toBe(within(row).getByRole("rowheader"));
  expect(screen.queryByRole("alert")).toBeNull();
  // The counts and the view are read once more.
  await vi.waitFor(() => expect(counts()).toBe(12));
  expect(lists().filter((u) => !u.includes("/retry"))).toHaveLength(listed + 1);
  await vi.waitFor(() => expect(screen.getByRole("link", { name: "Queued (1)" })).toBeTruthy());
  expect(document.activeElement).toBe(within(rowOf("Scheduled publish Hello")).getByRole("rowheader"));
});

test("changed_since shows the Banner with a link and focuses it", async () => {
  serveActions([failedPublish], () => conflict("changed_since", "it's out of date: what it works on changed since it failed"));
  render(Jobs);
  await pressRetry();
  const alert = await vi.waitFor(() => screen.getByRole("alert"));
  expect(alert.textContent).toContain("This post changed after the job failed, so retrying could publish an older version. Schedule it again from the post.");
  expect(within(alert).getByRole("link", { name: "Open the post" }).getAttribute("href")).toBe("/admin/collections/posts/p1/");
  await vi.waitFor(() => expect(document.activeElement?.contains(alert)).toBe(true));
  expect(screen.getByRole("status").textContent).toBe("");
});

test("a content type's changed_since points to Content types; a post that's gone gets no link", async () => {
  const change = job({ id: "j7", kind: "schema_change", state: "failed", document: null, error: { code: "schema_changed" }, canRetry: true });
  const orphan = { ...failedPublish, id: "j8", kind: "unpublish", document: null };
  serveActions([change, orphan], () => conflict("changed_since", "it's out of date"));
  render(Jobs);
  await pressRetry("Content type change");
  const alert = await vi.waitFor(() => screen.getByRole("alert"));
  expect(alert.textContent).toContain(
    "This content type changed after the job failed, so retrying could apply an older version. Make the change again from Content types.",
  );
  expect(alert.textContent).not.toContain("post");
  expect(within(alert).getByRole("link", { name: "Open Content types" }).getAttribute("href")).toBe("/admin/content-types/");
  await vi.waitFor(() => expect(document.activeElement?.contains(alert)).toBe(true));
  await pressRetry("Scheduled unpublish");
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("This post changed"));
  expect(within(screen.getByRole("alert")).queryByRole("link")).toBeNull();
  await vi.waitFor(() => expect(document.activeElement?.contains(screen.getByRole("alert"))).toBe(true));
});

test("each known refusal reads as the admin's sentence; an unknown one as the server's", async () => {
  const answers = [conflict("newer_pending", "a newer job for the same thing is pending"), conflict("from_a_newer_server", "Something new went wrong.")];
  serveActions([failedPublish], () => answers.shift()!);
  render(Jobs);
  await pressRetry();
  await vi.waitFor(() =>
    expect(screen.getByRole("alert").textContent).toContain("A newer job for the same thing is already waiting to run, so this one can't go back in the queue."),
  );
  expect(screen.getByRole("alert").textContent).not.toContain("a newer job for the same thing is pending");
  expect(within(screen.getByRole("alert")).queryByRole("link")).toBeNull();
  await pressRetry();
  await vi.waitFor(() => expect(screen.getByRole("alert").textContent).toContain("Something new went wrong."));
});

test("Cancel asks first, with the safe button focused", async () => {
  const jobs = [queued];
  serveActions(jobs, () => ((jobs[0] = cancelled), answer(cancelled)));
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  const cancel = await vi.waitFor(() => screen.getByRole("button", { name: "Cancel Scheduled publish Hello" }));
  cancel.focus();
  await fireEvent.click(cancel);
  const dialog = await vi.waitFor(() => screen.getByRole("dialog", { name: "Cancel this job?" }));
  expect(dialog.textContent).toContain("It won't run. A scheduled publish is unscheduled.");
  const keep = within(dialog).getByRole("button", { name: "Keep it" });
  expect(document.activeElement).toBe(keep);
  expect(within(dialog).getByRole("button", { name: "Cancel job" }).classList.contains("danger")).toBe(true);
  // Keeping it sends nothing and hands focus back.
  await fireEvent.click(keep);
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(posts()).toEqual([]);
  expect(document.activeElement).toBe(cancel);
  await fireEvent.click(cancel);
  await fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Cancel job" }));
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe("Cancelled."));
  expect(posts()).toEqual(["/api/admin/jobs/j3/cancel"]);
  expect(screen.queryByRole("dialog")).toBeNull();
  const row = rowOf("Scheduled publish Hello");
  expect(row.children[1].textContent).toBe("Cancelled");
  expect(document.activeElement).toBe(within(row).getByRole("rowheader"));
  // The links count it where it went.
  await vi.waitFor(() => expect(screen.getByRole("link", { name: "Cancelled (1)" })).toBeTruthy());
  expect(screen.getByRole("link", { name: "Queued (0)" })).toBeTruthy();
});

test("a refused Cancel says why in the dialog", async () => {
  serveActions([queued], () => conflict("running", "Can't stop a running job."));
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  await fireEvent.click(await vi.waitFor(() => screen.getByRole("button", { name: "Cancel Scheduled publish Hello" })));
  await fireEvent.click(screen.getByRole("button", { name: "Cancel job" }));
  const dialog = screen.getByRole("dialog");
  await vi.waitFor(() => expect(within(dialog).getByRole("alert").textContent).toContain("This job is running now, and a running job can't be stopped."));
  expect(screen.getByRole("status").textContent).toBe("");
});

test("a job that's gone says so and leaves the view", async () => {
  const jobs = [failedPublish, queued];
  serveActions(jobs, (url) => {
    jobs.splice(jobs.findIndex((j) => url.includes(`/${j.id}/`)), 1);
    return problem(404, { title: "Not found" });
  });
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  await pressRetry();
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe("This job is gone. It may have been cleaned up."));
  await vi.waitFor(() => expect(screen.queryByRole("rowheader", { name: /^Scheduled publish Hello Retry/ })).toBeNull());
  expect(screen.getAllByRole("rowheader")).toHaveLength(1);
  expect(screen.queryByRole("alert")).toBeNull();
  // Cancel too: the dialog closes on it.
  await fireEvent.click(screen.getByRole("button", { name: "Cancel Scheduled publish Hello" }));
  await fireEvent.click(screen.getByRole("button", { name: "Cancel job" }));
  await vi.waitFor(() => screen.getByText(/^No jobs yet\./));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(screen.getByRole("status").textContent).toBe("This job is gone. It may have been cleaned up.");
});

test("no button the row's canRetry/canCancel forbids", async () => {
  serve([
    { ...failedPublish, canRetry: false },
    { ...queued, canCancel: false },
    // A flag that doesn't fit the state offers nothing either.
    job({ id: "j6", kind: "image_sizes", state: "done", canRetry: true, canCancel: true }),
  ]);
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  await vi.waitFor(() => screen.getByRole("table", { name: "All jobs" }));
  expect(screen.queryAllByRole("button", { name: /^(Retry|Cancel)/ })).toEqual([]);
});

test("a retried row that leaves Failed on the next poll hands focus to the heading", async () => {
  const jobs = [failedPublish];
  serveActions(jobs, () => ((jobs[0] = retried), answer(retried)));
  render(Jobs);
  await pressRetry();
  // The re-read after it finds it queued, out of Failed.
  await vi.waitFor(() => screen.getByText("No jobs in this view."));
  expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1, name: "Jobs" }));
  expect(screen.getByRole("status").textContent).toBe("Retried. It runs next.");
});

test("a poll that left before a Retry landed doesn't put the old row back", async () => {
  const jobs = [failedPublish, { ...queued, id: "j10", kind: "image_sizes" }];
  let held: (() => void) | undefined;
  let holding = false;
  serveActions(jobs, () => ((jobs[0] = retried), answer(retried)));
  const read = vi.mocked(fetch).getMockImplementation()!;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      const res = await read(url, init); // the rows as they are when the read leaves
      if (holding && !url.includes("limit=0") && init?.method !== "POST") await new Promise<void>((r) => (held = r));
      return res;
    }),
  );
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  await vi.waitFor(() => screen.getByRole("button", { name: "Retry Scheduled publish Hello" }));
  holding = true;
  await vi.advanceTimersByTimeAsync(5000);
  expect(held).toBeTruthy();
  const stale = held!;
  holding = false;
  await pressRetry();
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe("Retried. It runs next."));
  stale();
  await vi.advanceTimersByTimeAsync(0);
  expect(rowOf("Scheduled publish Hello").children[1].textContent).toBe("Queued");
  expect(screen.queryByRole("button", { name: "Retry Scheduled publish Hello" })).toBeNull();
  // Polling goes on: a queued row is still on screen.
  const before = lists().length;
  await vi.advanceTimersByTimeAsync(5000);
  expect(lists().length).toBeGreaterThan(before);
});

test("a Retry that lands after the view changed says nothing there", async () => {
  let land: (() => void) | undefined;
  serveActions([failedPublish], () => new Promise<Response>((r) => (land = () => r(conflict("changed_since", "it's out of date")))));
  render(Jobs);
  await pressRetry();
  await vi.waitFor(() => expect(land).toBeTruthy());
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=done");
  await vi.waitFor(() => screen.getByText("No jobs in this view."));
  const focused = document.activeElement;
  const reads = () => lists().filter((u) => !u.includes("/retry")).length;
  const [listed, counted] = [reads(), counts()];
  land!();
  await vi.advanceTimersByTimeAsync(0);
  expect(screen.queryByRole("alert")).toBeNull();
  expect(document.activeElement).toBe(focused);
  expect(screen.getByRole("status").textContent).toBe("");
  // The new view and its counts are read again, after whatever the POST changed.
  await vi.waitFor(() => expect(counts()).toBe(counted + 6));
  expect(reads()).toBe(listed + 1);
});

test("what an action said goes with the view", async () => {
  const jobs = [failedPublish];
  serveActions(jobs, () => ((jobs[0] = retried), answer(retried)));
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=all");
  render(Jobs);
  await pressRetry();
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe("Retried. It runs next."));
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=queued");
  await vi.waitFor(() => expect(screen.getByRole("status").textContent).toBe(""));
});

test("a Retry on another row works while one is on its way; the same one twice sends once", async () => {
  const other = { ...failedPublish, id: "j9", kind: "unpublish" };
  const waiting: (() => void)[] = [];
  serveActions([failedPublish, other], (url) => new Promise<Response>((r) => waiting.push(() => r(answer({ ...(url.includes("j9") ? other : failedPublish), state: "queued", canRetry: false })))));
  render(Jobs);
  const first = await pressRetry();
  await fireEvent.click(first);
  await pressRetry("Scheduled unpublish Hello");
  await vi.waitFor(() => expect(posts()).toEqual(["/api/admin/jobs/j1/retry", "/api/admin/jobs/j9/retry"]));
  waiting.forEach((f) => f());
});

test("a row that leaves the view hands focus to the next row, else the one before", async () => {
  const a = { ...failedPublish, id: "ja", kind: "image_sizes", document: null };
  const b = { ...failedPublish, id: "jb", kind: "hash_files", document: null };
  const c = { ...failedPublish, id: "jc", kind: "file_attributes", document: null };
  const jobs = [a, b, c];
  serveActions(jobs, (url) => {
    const i = jobs.findIndex((j) => url.includes(`/${j.id}/`));
    jobs[i] = { ...jobs[i], state: "queued", canRetry: false };
    return answer(jobs[i]);
  });
  render(Jobs);
  const header = (name: string) => screen.getByRole("rowheader", { name: new RegExp(`^${name}`) });
  // The middle one goes: the next one takes focus, and the result is still read out.
  await pressRetry("File fingerprints");
  await vi.waitFor(() => expect(screen.queryByRole("rowheader", { name: /^File fingerprints/ })).toBeNull());
  expect(document.activeElement).toBe(header("File details"));
  expect(screen.getByRole("status").textContent).toBe("Retried. It runs next.");
  // The last one goes: the one before it.
  await pressRetry("File details");
  await vi.waitFor(() => expect(screen.queryByRole("rowheader", { name: /^File details/ })).toBeNull());
  expect(document.activeElement).toBe(header("Image sizes"));
});

test("a poll that takes the focused row's details away moves focus to the next row", async () => {
  const one = { ...queued, id: "q1", kind: "image_sizes", document: null };
  const two = { ...queued, id: "q2", kind: "hash_files", document: null };
  const jobs = [one, two];
  serve(jobs);
  page.url = new URL("https://cms.test/admin/tools/jobs/?state=queued");
  render(Jobs);
  const details = await vi.waitFor(() => screen.getByRole("button", { name: "Details Image sizes" }));
  await fireEvent.click(details);
  const panel = document.getElementById(details.getAttribute("aria-controls")!)!;
  // Focus in the detail line, which goes with its job.
  panel.tabIndex = -1;
  panel.focus();
  jobs.splice(0, 1);
  await vi.advanceTimersByTimeAsync(5000);
  await vi.waitFor(() => expect(screen.queryByRole("rowheader", { name: /^Image sizes/ })).toBeNull());
  expect(document.activeElement).toBe(screen.getByRole("rowheader", { name: /^File fingerprints/ }));
});

// @vitest-environment jsdom
// The failed-jobs count (spec D3): a bubble on Tools › Jobs and a Dashboard notice, both
// counting failures after the seen mark.
import { cleanup, render, screen } from "@testing-library/svelte";
import { flushSync } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import Sidebar from "#lib/ui/Sidebar.svelte";
import Dashboard from "../../routes/+page.svelte";
import { failedCount, refreshFailed, seeFailed } from "./count.svelte.ts";
import { justAfter } from "./seen.ts";

vi.mock("$app/navigation", () => ({ afterNavigate: vi.fn() }));
vi.mock("$app/state", () => ({ page: { url: new URL("https://cms.test/admin/") } }));
vi.stubGlobal("matchMedia", () => ({ addEventListener() {}, removeEventListener() {} }));

const items = [
  { href: "/admin/tools/jobs/", label: "Jobs", icon: "clock", group: "Tools" },
  { href: "/admin/collections/users/", label: "Users", icon: "users", group: "" },
] as never;
const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
type Failure = { id: string; finishedAt: string };
const MINUTES_5 = 5 * 60 * 1000;
const WEEK = 7 * 24 * 60 * 60 * 1000;
// Each test starts an hour on, so no read from the one before holds it back.
let now = Date.parse("2026-12-27T09:00:00Z");
/** A failure `ago` ms before now, at microsecond `us` within that millisecond. */
const failedAt = (id: string, ago: number, us = 1): Failure => ({ id, finishedAt: new Date(now - ago).toISOString().replace("Z", `${String(us).padStart(3, "0")}Z`) });
/** Microseconds since the epoch, as the server compares times. */
const micros = (t: string) => {
  const [, whole, frac = "", zone] = /^(.+:\d\d)(?:\.(\d+))?(Z|[+-].+)$/.exec(t)!;
  return Date.parse(whole + zone) * 1000 + Number(frac.padEnd(6, "0").slice(0, 6));
};
/** The failed jobs on the server, newest failure first. */
let failures: Failure[] = [];
const asks = () => vi.mocked(fetch).mock.calls.map(([url]) => new URL(String(url), "https://cms.test").searchParams);
const KEY = "tachyon.jobs.seen.u1";

beforeEach(() => {
  now += 60 * 60 * 1000;
  localStorage.clear();
  failures = [failedAt("j2", 60_000), failedAt("j1", 120_000)];
  failedCount.count = 0;
  Object.assign(session, {
    me: { id: "u1", email: "ann@example.com", role: "admin" },
    access: { collections: {}, globals: {}, schemas: false, users: true },
    schemas: [],
  });
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      const since = micros(new URL(url, "https://cms.test").searchParams.get("since")!);
      const newer = failures.filter((f) => micros(f.finishedAt) >= since);
      return answer({ docs: newer.slice(0, 1), totalDocs: newer.length, page: 1, limit: 1, hasNextPage: newer.length > 1 });
    }),
  );
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

/** Asks at `now` and waits for the answer, `count` failures, to land. */
const read = async (count: number) => {
  refreshFailed(now);
  await vi.waitFor(() => expect(failedCount.count).toBe(count));
  flushSync();
};
const bubble = () => screen.queryByRole("link", { name: /failed/, hidden: true });
const notice = () => screen.queryByText(/failed in the last 7 days/);
const mark = () => JSON.parse(localStorage.getItem(KEY)!);

test("one microsecond on, exactly, from the server's times", () => {
  expect(justAfter("2026-12-27T09:00:00.123456Z")).toBe("2026-12-27T09:00:00.123457Z");
  expect(justAfter("2026-12-27T09:00:00.123999Z")).toBe("2026-12-27T09:00:00.124000Z");
  expect(justAfter("2026-12-27T23:59:59.999999Z")).toBe("2026-12-28T00:00:00.000000Z");
  expect(justAfter("2026-12-27T09:00:00Z")).toBe("2026-12-27T09:00:00.000001Z");
  expect(justAfter("2026-12-27T09:00:00.5Z")).toBe("2026-12-27T09:00:00.500001Z");
  expect(justAfter("2026-12-27T10:00:00.000001+01:00")).toBe("2026-12-27T09:00:00.000002Z");
});

test("the bubble counts only failures after the seen mark", async () => {
  localStorage.setItem(KEY, JSON.stringify(failures[1]));
  render(Sidebar, { items });
  await read(1);
  const q = asks()[0];
  expect([q.get("state"), q.get("since"), q.has("after")]).toEqual(["failed", justAfter(failures[1].finishedAt), false]);
  expect(bubble()?.getAttribute("aria-label")).toBe("Jobs, 1 failed");
});

test("with no mark, or one older than a week, the count goes back 7 days", async () => {
  await read(2);
  expect(now - Date.parse(asks()[0].get("since")!)).toBe(WEEK);
  localStorage.setItem(KEY, JSON.stringify(failedAt("j0", WEEK + 1)));
  now += MINUTES_5;
  failedCount.count = 0;
  await read(2);
  expect(now - Date.parse(asks()[1].get("since")!)).toBe(WEEK);
});

test("a mark from an earlier build, a bare id under the shared key, is ignored", async () => {
  localStorage.setItem("tachyon.jobs.seen", "j2");
  localStorage.setItem(KEY, "j2");
  await read(2);
  expect(now - Date.parse(asks()[0].get("since")!)).toBe(WEEK);
});

test("each user has a mark of their own", async () => {
  localStorage.setItem("tachyon.jobs.seen.u2", JSON.stringify(failures[0]));
  await read(2);
});

test("the bubble's number is in the link's accessible name", async () => {
  render(Sidebar, { items });
  await read(2);
  const link = screen.getByRole("link", { name: "Jobs, 2 failed", hidden: true });
  expect(link.textContent).toBe("Jobs2");
  // The heading's copy of the number is for the eye: the link already says it.
  expect(screen.getByRole("heading", { hidden: true }).querySelector("[aria-hidden='true']")?.textContent).toBe("2");
});

test("dismissing the notice sets the mark, hides both and puts focus on the heading", async () => {
  render(Sidebar, { items });
  render(Dashboard);
  await read(2);
  expect(notice()?.textContent).toBe("2 jobs failed in the last 7 days.");
  expect(screen.getByRole("link", { name: "Review jobs" }).getAttribute("href")).toBe("/admin/tools/jobs/?state=failed");
  const dismiss = screen.getByRole("button", { name: "Dismiss" });
  dismiss.focus();
  dismiss.click();
  flushSync();
  expect(mark()).toEqual(failures[0]);
  expect(notice()).toBeNull();
  expect(bubble()).toBeNull();
  expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1, name: "Dashboard" }));
});

test("a new failure brings both back", async () => {
  render(Sidebar, { items });
  render(Dashboard);
  await read(2);
  screen.getByRole("button", { name: "Dismiss" }).click();
  failures = [failedAt("j3", 0), ...failures];
  now += MINUTES_5;
  await read(1);
  expect(asks().at(-1)!.get("since")).toBe(justAfter(failures[1].finishedAt));
  expect(notice()?.textContent).toBe("1 job failed in the last 7 days.");
  expect(bubble()?.getAttribute("aria-label")).toBe("Jobs, 1 failed");
});

test("the marked job retried keeps what was dismissed dismissed, and failing again counts once", async () => {
  await read(2);
  seeFailed();
  // Retried: j2 leaves the failed list, and j1, already seen, mustn't come back.
  const [j2, j1] = failures;
  failures = [j1];
  now += MINUTES_5;
  refreshFailed(now);
  await vi.waitFor(() => expect(fetch).toHaveBeenCalledTimes(2));
  await new Promise((r) => setTimeout(r));
  expect(failedCount.count).toBe(0);
  // It fails again, later: that failure is new.
  failures = [{ id: j2.id, finishedAt: failedAt("j2", 0, 7).finishedAt }, j1];
  now += MINUTES_5;
  await read(1);
});

test("a count that lands after the Failed view marked seen is dropped", async () => {
  let land!: () => void;
  const held = new Promise<void>((r) => (land = r));
  const served = vi.mocked(fetch).getMockImplementation()!;
  vi.mocked(fetch).mockImplementationOnce(async (...args) => (await held, served(...args)));
  refreshFailed(now);
  seeFailed(failures[0]);
  land();
  await vi.waitFor(() => expect(fetch).toHaveBeenCalledTimes(1));
  await new Promise((r) => setTimeout(r, 10));
  expect(failedCount.count).toBe(0);
  expect(mark()).toEqual(failures[0]);
});

test("asks at most every five minutes", async () => {
  await read(2);
  refreshFailed(now + MINUTES_5 - 1);
  expect(fetch).toHaveBeenCalledTimes(1);
  refreshFailed(now + MINUTES_5);
  expect(fetch).toHaveBeenCalledTimes(2);
});

test("someone else signed in asks again at once", async () => {
  await read(2);
  session.me = { id: "u2", email: "bo@example.com", role: "admin" };
  refreshFailed(now);
  expect(fetch).toHaveBeenCalledTimes(2);
});

test("non-Admins never ask", async () => {
  session.access = { collections: {}, globals: {}, schemas: false, users: false } as never;
  failedCount.count = 3;
  render(Sidebar, { items });
  refreshFailed(now);
  flushSync();
  expect(fetch).not.toHaveBeenCalled();
  expect(bubble()).toBeNull();
});

test("losing the users ability hides both at once, before the next read", async () => {
  render(Sidebar, { items });
  render(Dashboard);
  await read(2);
  session.access = { collections: {}, globals: {}, schemas: false, users: false } as never;
  flushSync();
  expect(bubble()).toBeNull();
  expect(notice()).toBeNull();
});

test("storage that throws keeps no mark and breaks nothing", async () => {
  vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
    throw new DOMException("denied", "SecurityError");
  });
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
    throw new DOMException("denied", "QuotaExceededError");
  });
  render(Sidebar, { items });
  render(Dashboard);
  await read(2);
  expect(now - Date.parse(asks()[0].get("since")!)).toBe(WEEK);
  screen.getByRole("button", { name: "Dismiss" }).click();
  flushSync();
  expect(notice()).toBeNull();
});

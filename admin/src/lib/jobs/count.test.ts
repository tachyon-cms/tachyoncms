// @vitest-environment jsdom
// The failed-jobs count (spec D3): a bubble on Tools › Jobs and a Dashboard notice, both
// counting failures newer than the seen mark.
import { cleanup, render, screen } from "@testing-library/svelte";
import { flushSync } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import Sidebar from "#lib/ui/Sidebar.svelte";
import Dashboard from "../../routes/+page.svelte";
import { failedCount, refreshFailed } from "./count.svelte.ts";

vi.mock("$app/navigation", () => ({ afterNavigate: vi.fn() }));
vi.mock("$app/state", () => ({ page: { url: new URL("https://cms.test/admin/") } }));
vi.stubGlobal("matchMedia", () => ({ addEventListener() {}, removeEventListener() {} }));

const items = [
  { href: "/admin/tools/jobs/", label: "Jobs", icon: "clock", group: "Tools" },
  { href: "/admin/collections/users/", label: "Users", icon: "users", group: "" },
] as never;
const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
/** Answers the count with `failures`, newest first, each a job id. */
let failures: string[] = [];
const asks = () => vi.mocked(fetch).mock.calls.map(([url]) => new URL(String(url), "https://cms.test").searchParams);
// Each test starts an hour on, so no read from the one before holds it back.
let now = Date.parse("2026-12-27T09:00:00Z");
const MINUTES_5 = 5 * 60 * 1000;

beforeEach(() => {
  now += 60 * 60 * 1000;
  localStorage.clear();
  failures = ["j2", "j1"];
  failedCount.count = 0;
  Object.assign(session, {
    me: { id: "u1", email: "ann@example.com", role: "admin" },
    access: { collections: {}, globals: {}, schemas: false, users: true },
    schemas: [],
  });
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      const after = new URL(url, "https://cms.test").searchParams.get("after");
      const newer = after && failures.includes(after) ? failures.slice(0, failures.indexOf(after)) : failures;
      return answer({ docs: newer.slice(0, 1).map((id) => ({ id })), totalDocs: newer.length, page: 1, limit: 1, hasNextPage: newer.length > 1 });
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

test("the bubble counts only failures newer than the seen mark", async () => {
  localStorage.setItem("tachyon.jobs.seen", "j1");
  render(Sidebar, { items });
  await read(1);
  const q = asks()[0];
  expect([q.get("state"), q.get("after")]).toEqual(["failed", "j1"]);
  expect(now - Date.parse(q.get("since")!)).toBe(7 * 24 * 60 * 60 * 1000);
  expect(bubble()?.getAttribute("aria-label")).toBe("Jobs, 1 failed");
});

test("the bubble's number is in the link's accessible name", async () => {
  render(Sidebar, { items });
  await read(2);
  const link = screen.getByRole("link", { name: "Jobs, 2 failed", hidden: true });
  expect(link.textContent).toBe("Jobs2");
  // The heading's copy of the number is for the eye: the link already says it.
  expect(screen.getByRole("heading", { hidden: true }).querySelector("[aria-hidden='true']")?.textContent).toBe("2");
});

test("dismissing the notice sets the mark and hides both", async () => {
  render(Sidebar, { items });
  render(Dashboard);
  await read(2);
  expect(notice()?.textContent).toBe("2 jobs failed in the last 7 days.");
  expect(screen.getByRole("link", { name: "Review jobs" }).getAttribute("href")).toBe("/admin/tools/jobs/?state=failed");
  screen.getByRole("button", { name: "Dismiss" }).click();
  flushSync();
  expect(localStorage.getItem("tachyon.jobs.seen")).toBe("j2");
  expect(notice()).toBeNull();
  expect(bubble()).toBeNull();
});

test("a new failure brings both back", async () => {
  render(Sidebar, { items });
  render(Dashboard);
  await read(2);
  screen.getByRole("button", { name: "Dismiss" }).click();
  failures = ["j3", "j2", "j1"];
  now += MINUTES_5;
  await read(1);
  expect(asks().at(-1)!.get("after")).toBe("j2");
  expect(notice()?.textContent).toBe("1 job failed in the last 7 days.");
  expect(bubble()?.getAttribute("aria-label")).toBe("Jobs, 1 failed");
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
  expect(asks()[0].has("after")).toBe(false);
  screen.getByRole("button", { name: "Dismiss" }).click();
  flushSync();
  expect(notice()).toBeNull();
});

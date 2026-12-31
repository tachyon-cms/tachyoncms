// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session, type SchemaEntry } from "#lib/session.svelte.ts";
import TypesList from "./TypesList.svelte";

vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
const { request } = await import("#lib/api/client.ts");
// The component imports this on first use. Loaded here, a slow runner compiling it can't
// outlast a findBy wait.
await import("./Templates.svelte");

const entry = (slug: string, more: Partial<SchemaEntry> = {}, kind?: "global"): SchemaEntry => ({
  id: slug,
  schemaVersion: 1,
  schema: { slug, kind, fields: [] },
  builtin: false,
  dataOnly: [],
  ...more,
});
const job = (id: string) => ({ id, kind: "schema_change", state: "running" as const, runAt: new Date().toISOString() });
const calls = () => vi.mocked(request).mock.calls.map(([, path]) => path as string);

beforeEach(() => {
  vi.useFakeTimers();
  session.access = { collections: { posts: { read: true }, pages: { read: true }, users: { read: true } }, globals: { site: { read: true } }, schemas: true, users: true };
});
afterEach(() => {
  cleanup();
  vi.mocked(request).mockReset();
  vi.useRealTimers();
});

test("each pending job is followed once across reloads, and nothing is sent after unmount", async () => {
  let doneA = false;
  vi.mocked(request).mockImplementation(async (_m, path) => {
    if (path === "/api/admin/collections")
      return { docs: [entry("posts", doneA ? {} : { pendingJob: job("a") }), entry("pages", { pendingJob: job("b") })] };
    if (path === "/api/admin/jobs/a") {
      doneA = true;
      return { ...job("a"), state: "done", attempts: 1, finishedAt: null, result: null };
    }
    if (path === "/api/admin/jobs/b") return { ...job("b"), attempts: 1, finishedAt: null, result: null };
    return { totalDocs: 3 };
  });
  const { unmount } = render(TypesList);
  // Job a ends at the first poll, so the list reloads while b still runs.
  for (let i = 0; i < 5; i++) await vi.advanceTimersByTimeAsync(1000);
  expect(calls().filter((p) => p === "/api/admin/collections")).toHaveLength(2);
  expect(calls().filter((p) => p === "/api/admin/jobs/a")).toHaveLength(1);
  expect(calls().filter((p) => p === "/api/admin/jobs/b")).toHaveLength(5);
  unmount();
  const before = calls().length;
  await vi.advanceTimersByTimeAsync(10_000);
  expect(calls()).toHaveLength(before);
});

test("names link to the builder; globals, users and failed counts show a dash", async () => {
  vi.mocked(request).mockImplementation(async (_m, path) => {
    if (path === "/api/admin/collections") return { docs: [entry("posts"), entry("pages"), entry("site", {}, "global"), entry("users", { builtin: true })] };
    if (path === "/api/pages") throw new Error("down");
    return { totalDocs: 3 };
  });
  render(TypesList);
  await vi.advanceTimersByTimeAsync(0);
  const cells = (name: string) => screen.getByRole("rowheader", { name }).closest("tr")!.querySelectorAll("td");
  expect(screen.getByRole("rowheader", { name: "Posts" }).querySelector("a")?.getAttribute("href")).toBe("/admin/content-types/edit/posts/?tab=fields");
  expect(cells("Posts")[2].textContent).toBe("3");
  expect(cells("Pages")[2].textContent).toBe("–");
  expect(cells("Site")[2].textContent).toBe("–");
  expect(cells("Users")[2].textContent).toBe("–");
  expect(calls()).not.toContain("/api/users");
});

test("a job whose poll fails is followed again, and its end reloads the list", async () => {
  let polls = 0;
  vi.mocked(request).mockImplementation(async (_m, path) => {
    if (path === "/api/admin/collections") return { docs: [entry("pages", polls < 3 ? { pendingJob: job("b") } : {})] };
    if (path === "/api/admin/jobs/b") {
      polls++;
      if (polls === 1) throw new Error("down");
      return { ...job("b"), state: polls === 3 ? "done" : "running", attempts: 1, finishedAt: null, result: null };
    }
    return { totalDocs: 3 };
  });
  render(TypesList);
  for (let i = 0; i < 4; i++) await vi.advanceTimersByTimeAsync(1000);
  expect(calls().filter((p) => p === "/api/admin/jobs/b")).toHaveLength(3);
  expect(calls().filter((p) => p === "/api/admin/collections")).toHaveLength(3);
  expect(screen.queryByText(/Changing…/)).toBeNull();
});

test("a change that started before today shows its date", async () => {
  const runAt = new Date(Date.now() - 86_400_000).toISOString();
  vi.mocked(request).mockImplementation(async (_m, path) => {
    if (path === "/api/admin/collections") return { docs: [entry("pages", { pendingJob: { ...job("c"), runAt } })] };
    if (path === "/api/admin/jobs/c") return new Promise(() => {});
    return { totalDocs: 3 };
  });
  render(TypesList);
  await vi.advanceTimersByTimeAsync(0);
  const date = new Intl.DateTimeFormat("en", { dateStyle: "medium" }).format(new Date(runAt));
  expect(screen.getByText(/Changing…/).textContent).toContain(date);
});

// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { problemError } from "#lib/api/errors.ts";
import type { SchemaEntry } from "#lib/session.svelte.ts";
import type { Preview } from "./changes.ts";
import { createDraft } from "./draft.svelte.ts";
import ReviewDialog from "./ReviewDialog.svelte";

vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
vi.mock("#lib/session.svelte.ts", async (load) => ({
  ...(await load<object>()),
  loadSession: vi.fn(async () => "ok"),
  announceSchemas: vi.fn(),
}));
const { request } = await import("#lib/api/client.ts");

type Answer = unknown | (() => unknown);
let routes: Record<string, Answer[]>;
const on = (key: string, ...answers: Answer[]) => (routes[key] = [...(routes[key] ?? []), ...answers]);
const sent = (key: string) => vi.mocked(request).mock.calls.filter(([m, p]) => `${m} ${p}` === key);
const refuse = (status: number, problem: object) => () => {
  throw problemError(status, { title: "Refused", ...problem });
};

const posts = (version = 4, fields: object[] = [{ name: "title", type: "text", label: "Title" }, { name: "excerpt", type: "text", label: "Excerpt" }]): SchemaEntry => ({
  id: "c1",
  schemaVersion: version,
  schema: { slug: "posts", labels: { singular: "Post", plural: "Posts" }, fields: fields as never[] },
  builtin: false,
  dataOnly: [],
});
const preview = (p: Partial<Preview> = {}): Preview => ({
  diff: { changes: [] },
  documents: 12,
  invalid: 0,
  examples: [],
  duplicates: [],
  needsConfirmation: false,
  cleared: 0,
  indexes: { create: [], drop: [] },
  pruned: 0,
  holdingFiles: 0,
  holding: {},
  ...p,
});
const removal = (n: number, path = "excerpt") =>
  preview({ diff: { changes: [{ type: "removed", path, kind: "text" }] }, holding: { [path]: n }, needsConfirmation: true });
const job = (state: string, result: unknown = null) => ({ id: "j1", kind: "schema_preview", state, attempts: 0, runAt: "2026-12-08T10:42:00Z", finishedAt: null, result });
const PREVIEW = "POST /api/admin/collections/posts/preview";
const PUT = "PUT /api/admin/collections/posts";
const GET = "GET /api/admin/collections/posts";

beforeEach(() => {
  routes = {};
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  vi.mocked(request).mockImplementation(async (method, path) => {
    const next = routes[`${method} ${path.split("?")[0]}`]?.shift();
    if (next === undefined) throw new Error(`unexpected ${method} ${path}`);
    return (typeof next === "function" ? next() : next) as never;
  });
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.mocked(request).mockReset();
});

/** The dialog over Posts with Excerpt removed in the draft, opened. */
function open(entry = posts()) {
  const draft = createDraft(entry);
  draft.remove(draft.schema.fields, 1);
  const props = { draft, slug: "posts", world: [entry], name: "Posts", onclose: vi.fn(), onerrors: vi.fn(), onsaved: vi.fn(), onrunning: vi.fn() };
  const { component } = render(ReviewDialog, { props });
  component.start();
  return props;
}

test("a 409 confirm at save redraws the review", async () => {
  on(PREVIEW, removal(3));
  on(PUT, refuse(409, { code: "confirm", preview: removal(5) }));
  open();
  await fireEvent.click(await screen.findByRole("button", { name: "Delete Excerpt from 3 posts and save" }));
  expect(await screen.findByRole("button", { name: "Delete Excerpt from 5 posts and save" })).toBeTruthy();
  expect(screen.getByText("Excerpt is removed. 5 of 12 posts have one; it's deleted from them.")).toBeTruthy();
  expect(sent(PUT)[0][2]).toMatchObject({ json: { confirm: true } });
});

test("a stale answer with a changed schema opens the stale dialog listing their changes", async () => {
  const theirs = posts(5, [{ name: "title", type: "text", label: "Title" }, { name: "rating", type: "number", label: "Rating" }]);
  on(PREVIEW, refuse(409, { code: "stale" }));
  on(GET, theirs);
  open();
  expect(await screen.findByText("Someone changed Posts since you opened it: added Rating, removed Excerpt.")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Reload their version" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Review mine against theirs" })).toBeTruthy();
});

test("review mine against theirs shows their additions as removals", async () => {
  const theirs = posts(5, [{ name: "title", type: "text", label: "Title" }, { name: "excerpt", type: "text", label: "Excerpt" }, { name: "rating", type: "number", label: "Rating" }]);
  on(PREVIEW, refuse(409, { code: "stale" }), removal(2, "rating"));
  on(GET, theirs);
  const { draft } = open();
  await fireEvent.click(await screen.findByRole("button", { name: "Review mine against theirs" }));
  expect(await screen.findByText("Rating is removed. 2 of 12 posts have one; it's deleted from them.")).toBeTruthy();
  expect(sent(PREVIEW)[1][2]).toMatchObject({ json: { schemaVersion: 5 } });
  expect(draft.baseline).toEqual(theirs.schema);
});

test("reload their version asks first, then takes theirs", async () => {
  const theirs = posts(5, [{ name: "title", type: "text", label: "Title" }]);
  on(PREVIEW, refuse(409, { code: "stale" }));
  on(GET, theirs);
  const { draft, onclose } = open();
  const ask = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValueOnce(true);
  const reload = await screen.findByRole("button", { name: "Reload their version" });
  await fireEvent.click(reload);
  expect(draft.version).toBe(4);
  await fireEvent.click(reload);
  expect(ask).toHaveBeenLastCalledWith("Discard your changes?");
  expect(draft.version).toBe(5);
  expect(draft.dirty).toBe(false);
  expect(onclose).toHaveBeenCalled();
});

test("a 202 follows the job and shows its state", async () => {
  vi.useFakeTimers();
  on(PREVIEW, { job: job("queued") });
  on("GET /api/admin/jobs/j1", job("queued"), job("running"), job("done", removal(3)));
  const { onrunning } = open();
  await vi.advanceTimersByTimeAsync(0);
  await tick();
  expect(screen.getByText("This is a big change, so it runs in the background. You can leave this page; it carries on.")).toBeTruthy();
  await vi.advanceTimersByTimeAsync(1000);
  expect(screen.getByText("Waiting to start")).toBeTruthy();
  expect(onrunning).toHaveBeenLastCalledWith(true);
  await vi.advanceTimersByTimeAsync(1000);
  expect(screen.getByText("Running")).toBeTruthy();
  await vi.advanceTimersByTimeAsync(1000);
  await tick();
  expect(screen.getByText("Excerpt is removed. 3 of 12 posts have one; it's deleted from them.")).toBeTruthy();
  expect(onrunning).toHaveBeenLastCalledWith(false);
});

test("a queued refusal follows the job it names", async () => {
  vi.useFakeTimers();
  on(PREVIEW, refuse(409, { code: "queued", job: "j9", detail: "a change to `posts` is already queued; wait for job j9" }));
  on("GET /api/admin/jobs/j9", { ...job("running"), id: "j9" }, { ...job("done"), id: "j9" });
  open();
  await vi.advanceTimersByTimeAsync(0);
  await tick();
  expect(screen.getByText("Another change to Posts is waiting to run (job j9). You can review yours once it's done.")).toBeTruthy();
  await vi.advanceTimersByTimeAsync(1000);
  expect(screen.getByText("Running")).toBeTruthy();
  expect(sent("GET /api/admin/jobs/j9")).toHaveLength(1);
  await vi.advanceTimersByTimeAsync(1000);
  await tick();
  expect(screen.getByRole("button", { name: "Review again" })).toBeTruthy();
});

test("a failed job's problem shows as the route's, with a way to review again", async () => {
  vi.useFakeTimers();
  const problem = { title: "Internal server error", status: 500, detail: "the job ran out of attempts; queue the change again" };
  on(PREVIEW, { job: job("queued") });
  on("GET /api/admin/jobs/j1", job("failed", { status: 500, problem }));
  open();
  await vi.advanceTimersByTimeAsync(1000);
  await tick();
  expect(screen.getByText("the job ran out of attempts; queue the change again")).toBeTruthy();
  on(PREVIEW, removal(1));
  await fireEvent.click(screen.getByRole("button", { name: "Review again" }));
  await vi.advanceTimersByTimeAsync(0);
  await tick();
  expect(screen.getByText("Excerpt is removed. 1 of 12 posts has one; it's deleted from it.")).toBeTruthy();
});

test("a save says what it did and closes", async () => {
  const saved = posts(5, [{ name: "title", type: "text", label: "Title" }]);
  on(PREVIEW, removal(3));
  on(PUT, { collection: saved, preview: removal(3) });
  const { onsaved, onclose } = open();
  await fireEvent.click(await screen.findByRole("button", { name: "Delete Excerpt from 3 posts and save" }));
  await vi.waitFor(() => expect(onsaved).toHaveBeenCalledWith("Saved. Posts now has 1 field."));
  expect(onclose).toHaveBeenCalled();
});

test("a 422 hands its errors to the builder and closes", async () => {
  const errors = [{ path: "fields.0.maxLength", message: "must be at least 1" }];
  on(PREVIEW, refuse(422, { errors }));
  const { onerrors, onclose } = open();
  await vi.waitFor(() => expect(onerrors).toHaveBeenCalledWith(errors));
  expect(onclose).toHaveBeenCalled();
});

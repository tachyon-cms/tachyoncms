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
  const props = { draft, slug: "posts", world: [entry], name: "Posts", onclose: vi.fn(), onerrors: vi.fn(), onsaved: vi.fn(), onrunning: vi.fn(), onentry: vi.fn() };
  const { component, unmount } = render(ReviewDialog, { props });
  component.start();
  return { ...props, component, unmount };
}

test("the review's lines are a named region a keyboard can scroll", async () => {
  on(PREVIEW, removal(3));
  open();
  const lines = await screen.findByRole("region", { name: "What this changes" });
  expect(lines.tabIndex).toBe(0);
  expect(lines.textContent).toContain("Excerpt is removed.");
  // The buttons sit after it, outside the box that scrolls.
  expect(lines.contains(screen.getByRole("button", { name: "Back to editing" }))).toBe(false);
});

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
  // The choice that loses nothing takes focus, though it comes second.
  await tick();
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Review mine against theirs" }));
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
  // A preview's job isn't a save: leaving would still lose the draft.
  expect(onrunning).toHaveBeenLastCalledWith(true, false);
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
  expect(screen.getByText("Another change to Posts is running. You can review yours once it's done.")).toBeTruthy();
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

test("a save whose indexes are still being built says lists may be slower", async () => {
  const saved = { ...posts(5, [{ name: "title", type: "text", label: "Title" }]), indexesPending: true };
  on(PREVIEW, removal(3));
  on(PUT, { collection: saved, preview: removal(3) });
  const { onsaved } = open();
  await fireEvent.click(await screen.findByRole("button", { name: "Delete Excerpt from 3 posts and save" }));
  await vi.waitFor(() =>
    expect(onsaved).toHaveBeenCalledWith("Saved. Posts now has 1 field. Lists may be slower for a while: its indexes are still being built."),
  );
});

test("a 422 hands its errors to the builder and closes", async () => {
  const errors = [{ path: "fields.0.maxLength", message: "must be at least 1" }];
  on(PREVIEW, refuse(422, { errors }));
  const { onerrors, onclose } = open();
  await vi.waitFor(() => expect(onerrors).toHaveBeenCalledWith(errors));
  expect(onclose).toHaveBeenCalled();
});

/** Lets fake timers and Svelte settle. */
const settle = async (ms = 0) => {
  await vi.advanceTimersByTimeAsync(ms);
  await tick();
};
const dialog = () => document.querySelector("dialog[open]");

test("a 422 duplicates says which field can't be unique yet", async () => {
  on(PREVIEW, refuse(422, { code: "duplicates", errors: [{ path: "title", message: "has duplicate values; make them unique first" }] }));
  const { onerrors } = open();
  expect(await screen.findByText("Title can't be unique yet: some posts share a value. Change them first.")).toBeTruthy();
  expect(onerrors).not.toHaveBeenCalled();
});

test("a preview with duplicates offers no save, only the way back", async () => {
  on(PREVIEW, { ...removal(3), duplicates: ["title"] });
  open();
  expect(await screen.findByText("Title can't be unique yet: some posts share a value. Change them first.")).toBeTruthy();
  expect(screen.getByRole("link", { name: "See them in the list, sorted by Title" }).getAttribute("href")).toBe("/admin/collections/posts/?sort=title");
  expect(screen.getAllByRole("button").map((b) => b.textContent)).toEqual(["Back to editing"]);
  expect(screen.getByRole("button", { name: "Back to editing" }).matches(":focus")).toBe(true);
});

test("a preview without duplicates offers its save beside the way back", async () => {
  on(PREVIEW, removal(3));
  open();
  await screen.findByRole("button", { name: "Delete Excerpt from 3 posts and save" });
  expect(screen.getAllByRole("button").map((b) => b.textContent)).toEqual(["Back to editing", "Delete Excerpt from 3 posts and save"]);
});

test("a save job that fails after Close opens the dialog again with the problem", async () => {
  vi.useFakeTimers();
  on(PREVIEW, removal(3));
  on(PUT, { job: job("queued") });
  on("GET /api/admin/jobs/j1", job("running"), job("failed", { status: 500, problem: { title: "Internal server error", detail: "the job ran out of attempts; queue the change again" } }));
  const { onsaved, onrunning } = open();
  await settle();
  await fireEvent.click(screen.getByRole("button", { name: "Delete Excerpt from 3 posts and save" }));
  await settle();
  await fireEvent.click(screen.getByRole("button", { name: "Close" }));
  expect(dialog()).toBeNull();
  await settle(1000);
  expect(dialog()).toBeNull();
  await settle(1000);
  expect(dialog()).not.toBeNull();
  expect(screen.getByText("the job ran out of attempts; queue the change again")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Review again" })).toBeTruthy();
  expect(onsaved).not.toHaveBeenCalled();
  expect(onrunning.mock.calls).toEqual([[true, true], [false]]);
});

test("a preview job that ends after Close opens the review, and it's kept for the next open", async () => {
  vi.useFakeTimers();
  on(PREVIEW, { job: job("queued") });
  on("GET /api/admin/jobs/j1", job("done", removal(3)));
  const { component } = open();
  await settle();
  await fireEvent.click(screen.getByRole("button", { name: "Close" }));
  expect(dialog()).toBeNull();
  await settle(1000);
  expect(dialog()).not.toBeNull();
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Back to editing" }));
  await fireEvent.click(screen.getByRole("button", { name: "Back to editing" }));
  expect(dialog()).toBeNull();
  component.start();
  await settle();
  expect(screen.getByText("Excerpt is removed. 3 of 12 posts have one; it's deleted from them.")).toBeTruthy();
  expect(sent(PREVIEW)).toHaveLength(1);
});

test("an answer to a review that was left is dropped, and a save sends what's on screen", async () => {
  let late: (v: unknown) => void = () => {};
  on(PREVIEW, () => new Promise((r) => (late = r)), removal(2, "body"));
  const entry = posts(4, [{ name: "title", type: "text", label: "Title" }, { name: "excerpt", type: "text", label: "Excerpt" }, { name: "body", type: "text", label: "Body" }]);
  const { draft, component } = open(entry);
  await fireEvent.click(await screen.findByRole("button", { name: "Back to editing" }));
  expect((sent(PREVIEW)[0][2] as { signal: AbortSignal }).signal.aborted).toBe(true);
  // Excerpt back, Body removed instead.
  draft.restore(draft.removed[0]);
  draft.remove(draft.schema.fields, 2);
  component.start();
  expect(await screen.findByRole("button", { name: "Delete Body from 2 posts and save" })).toBeTruthy();
  late(preview({ diff: { changes: [{ type: "removed", path: "excerpt", kind: "text" }] }, holding: { excerpt: 3 }, needsConfirmation: false }));
  await new Promise((r) => setTimeout(r));
  await tick();
  const save = screen.getByRole("button", { name: "Delete Body from 2 posts and save" });
  on(PUT, { collection: posts(5), preview: removal(2, "body") });
  await fireEvent.click(save);
  const [, , opts] = sent(PUT)[0] as [string, string, { json: { confirm: boolean; schema: { fields: { name: string }[] } } }];
  expect(opts.json.confirm).toBe(true);
  expect(opts.json.schema.fields.map((f) => f.name)).toEqual(["title", "excerpt"]);
});

test("a save that changed the draft since its review reviews again", async () => {
  on(PREVIEW, removal(3), removal(3));
  const { draft } = open();
  const button = await screen.findByRole("button", { name: "Delete Excerpt from 3 posts and save" });
  draft.schema.fields[0].label = "Heading";
  await fireEvent.click(button);
  await vi.waitFor(() => expect(sent(PREVIEW)).toHaveLength(2));
  expect(sent(PUT)).toHaveLength(0);
});

test("a big save names how many it touches", async () => {
  vi.useFakeTimers();
  on(PREVIEW, removal(3));
  on(PUT, { job: job("queued") });
  on("GET /api/admin/jobs/j1", job("running"));
  open();
  await settle();
  await fireEvent.click(screen.getByRole("button", { name: "Delete Excerpt from 3 posts and save" }));
  await settle();
  expect(screen.getByText("This is a big change (12 posts), so it runs in the background. You can leave this page; it carries on.")).toBeTruthy();
});

test("a queued job says when it started, unlocks when it ends, and focuses Review again", async () => {
  vi.useFakeTimers();
  on(PREVIEW, refuse(409, { code: "queued", job: "j9" }));
  on("GET /api/admin/jobs/j9", { ...job("running"), id: "j9" }, { ...job("done"), id: "j9" });
  const { onrunning } = open();
  await settle(1000);
  const time = new Date("2026-12-08T10:42:00Z").toLocaleTimeString("en", { hour: "numeric", minute: "2-digit" });
  expect(screen.getByText(`Another change to Posts is running (started ${time}). You can review yours once it's done.`)).toBeTruthy();
  await settle(1000);
  expect(onrunning.mock.calls).toEqual([[true], [false]]);
  expect(screen.getByText("Done")).toBeTruthy();
  expect(document.activeElement).toBe(screen.getByRole("button", { name: "Review again" }));
});

test("a 409 confirm at save fetches the new examples' titles", async () => {
  on(PREVIEW, removal(3));
  const examples = [{ id: "a1aaaaaaaa", errors: [{ path: "title", message: "too long" }] }];
  const changed = preview({
    diff: { changes: [{ type: "optionsChanged", path: "title" }] },
    invalid: 1,
    examples,
    needsConfirmation: true,
  });
  on(PUT, refuse(409, { code: "confirm", preview: changed }));
  on("GET /api/posts", { docs: [{ id: "a1aaaaaaaa", title: "Hello world" }] });
  open();
  await fireEvent.click(await screen.findByRole("button", { name: "Delete Excerpt from 3 posts and save" }));
  expect(await screen.findByRole("link", { name: "Hello world" })).toBeTruthy();
});

test("a content type gone at review closes the dialog", async () => {
  on(PREVIEW, refuse(404, {}));
  const { onclose } = open();
  await vi.waitFor(() => expect(onclose).toHaveBeenCalled());
  expect(dialog()).toBeNull();
});

test("leaving stops following the job", async () => {
  vi.useFakeTimers();
  on(PREVIEW, { job: job("queued") });
  on("GET /api/admin/jobs/j1", job("running"), job("running"));
  const { unmount } = open();
  await settle(1000);
  expect(sent("GET /api/admin/jobs/j1")).toHaveLength(1);
  unmount();
  await settle(5000);
  expect(sent("GET /api/admin/jobs/j1")).toHaveLength(1);
});

test("a failure keeps its request id", async () => {
  on(PREVIEW, refuse(500, { detail: "It broke.", requestId: "req-42" }));
  open();
  expect(await screen.findByText("It broke.")).toBeTruthy();
  expect(screen.getByText(/req-42/)).toBeTruthy();
});

test("starting twice sends one review", async () => {
  on(PREVIEW, removal(3));
  const { component } = open();
  component.start();
  await screen.findByRole("button", { name: "Delete Excerpt from 3 posts and save" });
  expect(sent(PREVIEW)).toHaveLength(1);
});

test("saving hands the builder the saved entry", async () => {
  const saved = posts(5, [{ name: "title", type: "text", label: "Title" }]);
  on(PREVIEW, removal(3));
  on(PUT, { collection: saved, preview: removal(3) });
  const { onentry } = open();
  await fireEvent.click(await screen.findByRole("button", { name: "Delete Excerpt from 3 posts and save" }));
  await vi.waitFor(() => expect(onentry).toHaveBeenCalledWith(saved));
});

test("a save job refused as stale after Close opens the stale dialog", async () => {
  vi.useFakeTimers();
  const theirs = posts(5, [{ name: "title", type: "text", label: "Title" }, { name: "rating", type: "number", label: "Rating" }]);
  on(PREVIEW, removal(3));
  on(PUT, { job: job("queued") });
  on("GET /api/admin/jobs/j1", job("failed", { status: 409, problem: { title: "Conflict", code: "stale" } }));
  on(GET, theirs);
  open();
  await settle();
  await fireEvent.click(screen.getByRole("button", { name: "Delete Excerpt from 3 posts and save" }));
  await settle();
  await fireEvent.click(screen.getByRole("button", { name: "Close" }));
  expect(dialog()).toBeNull();
  await settle(1000);
  expect(dialog()).not.toBeNull();
  expect(screen.getByText("Someone changed Posts since you opened it: added Rating, removed Excerpt.")).toBeTruthy();
});

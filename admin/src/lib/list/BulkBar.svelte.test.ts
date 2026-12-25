// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { addText } from "#lib/i18n/t.ts";
import trashText from "#lib/i18n/trash.json";
import BulkBar from "./BulkBar.svelte";
import type { Item } from "./bulk.ts";

// jsdom has no modal dialogs.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true;
};
HTMLDialogElement.prototype.close = function () {
  this.open = false;
};
const urls: string[] = [];
beforeEach(() => {
  urls.length = 0;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      urls.push(`${init?.method} ${decodeURIComponent(url)}`);
      if (url.endsWith("/b")) {
        return new Response(JSON.stringify({ title: "Forbidden", status: 403, detail: "You can only change documents you created." }), {
          status: 403,
          headers: { "content-type": "application/problem+json" },
        });
      }
      return new Response(null, { status: 204 });
    }),
  );
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const picked: Item[] = [
  { id: "a", title: "Alpha" },
  { id: "b", title: "Beta" },
];
const props = (over: Record<string, unknown> = {}) => ({
  slug: "posts",
  label: { one: "post", other: "posts" },
  actions: { trash: true, publish: false, unpublish: false, move: false, restore: false, purge: false },
  count: 2,
  onPage: 2,
  pageFull: true,
  total: 2,
  matching: false,
  onselectall: vi.fn(),
  onclear: vi.fn(),
  items: async () => picked,
  ondone: vi.fn(),
  ...over,
});

test("offers Select all N items once the page is full and there are more", async () => {
  const p = props({ total: 40 });
  render(BulkBar, p);
  expect(screen.getByText("All 2 items on this page are selected.")).toBeTruthy();
  await fireEvent.click(screen.getByRole("button", { name: "Select all 40 items" }));
  expect(p.onselectall).toHaveBeenCalled();
});

test("over 1000 matching says to narrow the list, and selects nothing more", async () => {
  const p = props({ total: 1001 });
  render(BulkBar, p);
  await fireEvent.click(screen.getByRole("button", { name: "Select all 1,001 items" }));
  expect(screen.getByText("Narrow the list to 1,000 items or fewer")).toBeTruthy();
  expect(p.onselectall).not.toHaveBeenCalled();
});

test("only the actions allowed show", () => {
  render(BulkBar, props({ actions: { trash: false, publish: true, unpublish: true, move: false, restore: false, purge: false } }));
  expect(screen.queryByRole("button", { name: "Move to Trash" })).toBeNull();
  expect(screen.getByRole("button", { name: "Publish" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Unpublish" })).toBeTruthy();
});

test("a partial trash is announced, Undo takes focus and brings back only the moved one", async () => {
  const p = props();
  render(BulkBar, p);
  await fireEvent.click(screen.getByRole("button", { name: "Move to Trash" }));
  const undo = await screen.findByRole("button", { name: "Undo" });
  const status = screen.getByRole("status");
  expect(status.textContent).toContain("Moved 1 post to the Trash. 1 couldn't be moved: Beta (you can only change documents you created).");
  await waitFor(() => expect(document.activeElement).toBe(undo));
  expect(p.ondone).toHaveBeenCalledTimes(1);
  urls.length = 0;
  await fireEvent.click(undo);
  await waitFor(() => expect(status.textContent).toContain("1 post is back from the Trash."));
  expect(urls).toEqual(["POST /api/posts/trash/a/restore"]);
  expect(p.ondone).toHaveBeenCalledTimes(2);
});

test("a double click on an action runs it once", async () => {
  const p = props();
  render(BulkBar, p);
  const button = screen.getByRole("button", { name: "Move to Trash" });
  await Promise.all([fireEvent.click(button), fireEvent.click(button)]);
  await screen.findByRole("button", { name: "Undo" });
  expect(urls.filter((u) => u.startsWith("DELETE")).sort()).toEqual(["DELETE /api/posts/a", "DELETE /api/posts/b"]);
  expect(p.ondone).toHaveBeenCalledTimes(1);
});

test("a double Undo restores once", async () => {
  const p = props();
  render(BulkBar, p);
  await fireEvent.click(screen.getByRole("button", { name: "Move to Trash" }));
  const undo = await screen.findByRole("button", { name: "Undo" });
  urls.length = 0;
  await Promise.all([fireEvent.click(undo), fireEvent.click(undo)]);
  await waitFor(() => expect(screen.getByRole("status").textContent).toContain("back from the Trash"));
  expect(urls).toEqual(["POST /api/posts/trash/a/restore"]);
  expect(p.ondone).toHaveBeenCalledTimes(2);
});

test("Undo sits beside the status region, not in it", async () => {
  render(BulkBar, props());
  await fireEvent.click(screen.getByRole("button", { name: "Move to Trash" }));
  const undo = await screen.findByRole("button", { name: "Undo" });
  expect(screen.getByRole("status").contains(undo)).toBe(false);
});

test("unmounted mid-action, later items never start and ondone isn't called", async () => {
  const many: Item[] = Array.from({ length: 8 }, (_, i) => ({ id: `n${i}`, title: `N${i}` }));
  const waiting: (() => void)[] = [];
  vi.stubGlobal(
    "fetch",
    vi.fn((url: string, init?: RequestInit) => {
      urls.push(`${init?.method} ${url}`);
      return new Promise<Response>((done) => waiting.push(() => done(new Response(null, { status: 204 }))));
    }),
  );
  const p = props({ items: async () => many, count: 8 });
  const { unmount } = render(BulkBar, p);
  await fireEvent.click(screen.getByRole("button", { name: "Move to Trash" }));
  await waitFor(() => expect(urls).toHaveLength(4));
  unmount();
  for (const w of waiting.splice(0)) w();
  await new Promise((r) => setTimeout(r, 20));
  for (const w of waiting.splice(0)) w();
  await new Promise((r) => setTimeout(r, 20));
  expect(urls).toHaveLength(4);
  expect(p.ondone).not.toHaveBeenCalled();
});

test("a new list while the matches are read stops the action before any write", async () => {
  let heard: AbortSignal | undefined;
  const p = props({
    matching: true,
    listKey: "?search=a",
    items: (signal: AbortSignal) =>
      new Promise((_, fail) => {
        heard = signal;
        signal.addEventListener("abort", () => fail(new DOMException("stopped", "AbortError")));
      }),
  });
  const { rerender } = render(BulkBar, p);
  await fireEvent.click(screen.getByRole("button", { name: "Move to Trash" }));
  expect(heard?.aborted).toBe(false);
  await rerender({ ...p, listKey: "?search=b" });
  await tick();
  expect(heard?.aborted).toBe(true);
  await waitFor(() => expect((screen.getByRole("button", { name: "Move to Trash" }) as HTMLButtonElement).disabled).toBe(false));
  expect(urls).toEqual([]);
  expect(p.ondone).not.toHaveBeenCalled();
  expect(screen.queryByRole("alert")).toBeNull();
});

const inTrash = { trash: false, publish: false, unpublish: false, move: false, restore: true, purge: true };

test("in the Trash only Restore and Delete permanently show", () => {
  addText(trashText);
  render(BulkBar, props({ actions: inTrash }));
  expect(screen.getAllByRole("button").map((b) => b.textContent)).toEqual(["Restore", "Delete permanently"]);
});

test("bulk restore lists failures by title with See why", async () => {
  addText(trashText);
  const errors = [{ path: "slug", message: "the published copy: must be unique" }];
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      urls.push(`${init?.method} ${decodeURIComponent(url)}`);
      if (url.includes("/b/")) {
        return new Response(JSON.stringify({ title: "Validation failed", status: 422, errors }), {
          status: 422,
          headers: { "content-type": "application/problem+json" },
        });
      }
      return new Response("{}", { status: 200, headers: { "content-type": "application/json" } });
    }),
  );
  const three: Item[] = [...picked, { id: "c", title: "Gamma" }];
  const onwhy = vi.fn();
  render(BulkBar, props({ actions: inTrash, items: async () => three, count: 3, onwhy }));
  await fireEvent.click(screen.getByRole("button", { name: "Restore" }));
  const status = screen.getByRole("status");
  await waitFor(() => expect(status.textContent).toBe("2 posts are back from the Trash. 1 couldn't be brought back: Beta (the published copy: must be unique)."));
  expect(urls.sort()).toEqual(["POST /api/posts/trash/a/restore", "POST /api/posts/trash/b/restore", "POST /api/posts/trash/c/restore"]);
  expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  const see = screen.getByRole("button", { name: "See why Beta" });
  await fireEvent.click(see);
  expect(onwhy).toHaveBeenCalledWith(expect.objectContaining({ item: { id: "b", title: "Beta" }, errors }), see);
});

test("bulk delete permanently confirms and deletes one by one", async () => {
  addText(trashText);
  const four: Item[] = ["a", "c", "d", "e"].map((id) => ({ id, title: id.toUpperCase() }));
  const p = props({ actions: inTrash, items: async () => four, count: 4 });
  render(BulkBar, p);
  await fireEvent.click(screen.getByRole("button", { name: "Delete permanently" }));
  const dialog = await screen.findByRole("dialog", { name: "Permanently delete 4 documents? This can't be undone." });
  expect(urls).toEqual([]);
  await fireEvent.click(within(dialog).getByRole("button", { name: "Delete permanently" }));
  await waitFor(() => expect(screen.getByRole("status").textContent).toBe("Deleted 4 posts."));
  expect(urls.sort()).toEqual(["DELETE /api/posts/trash/a", "DELETE /api/posts/trash/c", "DELETE /api/posts/trash/d", "DELETE /api/posts/trash/e"]);
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(p.ondone).toHaveBeenCalledTimes(1);
});

test("cancelling the permanent delete sends nothing", async () => {
  addText(trashText);
  const p = props({ actions: inTrash });
  render(BulkBar, p);
  await fireEvent.click(screen.getByRole("button", { name: "Delete permanently" }));
  await fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Cancel" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(urls).toEqual([]);
  expect(p.ondone).not.toHaveBeenCalled();
});

test("Escape cancels the permanent delete", async () => {
  addText(trashText);
  render(BulkBar, props({ actions: inTrash }));
  const opener = screen.getByRole("button", { name: "Delete permanently" });
  await fireEvent.click(opener);
  const dialog = await screen.findByRole("dialog");
  const e = new Event("cancel", { cancelable: true });
  dialog.dispatchEvent(e);
  expect(e.defaultPrevented).toBe(true);
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(urls).toEqual([]);
  expect(document.activeElement).toBe(opener);
});

test("a publish someone's editing stopped offers Publish the others, which sends only those", async () => {
  const bodies: string[] = [];
  let first = true;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      urls.push(`${init?.method} ${decodeURIComponent(url)}`);
      bodies.push(String(init?.body));
      if (first) {
        first = false;
        const by = { id: "u2", name: "Ana" };
        return new Response(JSON.stringify({ title: "Locked", status: 423, code: "locked", lockedBy: by, entries: [{ index: 1, collection: "posts", id: "b", lockedBy: by }] }), {
          status: 423,
          headers: { "content-type": "application/problem+json" },
        });
      }
      return new Response(JSON.stringify({ docs: [] }), { status: 200, headers: { "content-type": "application/json" } });
    }),
  );
  const three = [...picked, { id: "c", title: "Gamma" }];
  render(BulkBar, props({ count: 3, actions: { trash: false, publish: true, unpublish: false, move: false, restore: false, purge: false }, items: async () => three }));
  await fireEvent.click(screen.getByRole("button", { name: "Publish" }));
  const others = await screen.findByRole("button", { name: "Publish the others" });
  expect(screen.getByRole("status").textContent).toBe("Published 0 posts. 1 couldn't be published: Beta (Ana is editing it). 2 not published yet.");
  expect(urls).toEqual(["POST /api/publish-batch"]);
  await fireEvent.click(others);
  await waitFor(() => expect(urls).toHaveLength(2));
  expect(urls[1]).toBe("POST /api/publish-batch");
  expect((JSON.parse(bodies[1]) as { documents: { id: string }[] }).documents.map((d) => d.id)).toEqual(["a", "c"]);
  // The first run's refusal stays (P39).
  await waitFor(() => expect(screen.getByRole("status").textContent).toBe("Published 2 posts. 1 couldn't be published: Beta (Ana is editing it)."));
  expect(screen.queryByRole("button", { name: "Publish the others" })).toBeNull();
});

test("after Publish the others, Published counts both runs", async () => {
  let call = 0;
  vi.stubGlobal(
    "fetch",
    vi.fn(async () => {
      // The first chunk of 100 publishes; the second is refused for its first entry.
      if (++call === 2) {
        const by = { id: "u2", name: "Ana" };
        return new Response(JSON.stringify({ title: "Locked", status: 423, code: "locked", lockedBy: by, entries: [{ index: 0, collection: "posts", id: "d100", lockedBy: by }] }), {
          status: 423,
          headers: { "content-type": "application/problem+json" },
        });
      }
      return new Response(JSON.stringify({ docs: [] }), { status: 200, headers: { "content-type": "application/json" } });
    }),
  );
  const many = Array.from({ length: 102 }, (_, i) => ({ id: `d${i}`, title: `Doc ${i}` }));
  render(BulkBar, props({ count: 102, actions: { trash: false, publish: true, unpublish: false, move: false, restore: false, purge: false }, items: async () => many }));
  await fireEvent.click(screen.getByRole("button", { name: "Publish" }));
  await fireEvent.click(await screen.findByRole("button", { name: "Publish the others" }));
  await waitFor(() => expect(screen.getByRole("status").textContent).toBe("Published 101 posts. 1 couldn't be published: Doc 100 (Ana is editing it)."));
});

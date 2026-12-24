// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import BulkBar from "./BulkBar.svelte";
import type { Item } from "./bulk.ts";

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
  actions: { trash: true, publish: false, unpublish: false, move: false },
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
  render(BulkBar, props({ actions: { trash: false, publish: true, unpublish: true, move: false } }));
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

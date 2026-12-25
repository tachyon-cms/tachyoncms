// @vitest-environment jsdom
import { cleanup, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { goto } from "$app/navigation";
import { session, type SchemaEntry } from "#lib/session.svelte.ts";
import { page } from "../../../../test-page.svelte.ts";
import Trashed from "./+page.svelte";

vi.mock("$app/state", async () => ({ page: (await import("../../../../test-page.svelte.ts")).page }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

const answer = (body: unknown, status = 200) =>
  new Response(status === 204 ? null : JSON.stringify(body), { status, headers: { "content-type": status >= 400 ? "application/problem+json" : "application/json" } });
const entry: SchemaEntry = {
  id: "posts",
  schemaVersion: 1,
  builtin: false,
  dataOnly: [],
  schema: { slug: "posts", labels: { singular: "Post", plural: "Posts" }, admin: { useAsTitle: "title" }, fields: [{ name: "title", type: "text" }] },
};
const doc = { id: "a1", title: "Spring sale", deletedAt: new Date(Date.now() - 3 * 3600_000).toISOString() };
// What each request answers, by method and path; anything else is the trashed document.
let answers: Record<string, () => Response> = {};
const calls = () => vi.mocked(fetch).mock.calls.map((c) => `${(c[1] as RequestInit | undefined)?.method ?? "GET"} ${String(c[0])}`);

beforeEach(() => {
  page.params = { slug: "posts", id: "a1" };
  page.url = new URL("https://cms.test/admin/collections/posts/trash/a1/");
  session.schemas = [entry];
  session.access = { collections: { posts: { read: true, delete: true, fields: { title: { read: true } } } as never }, globals: {}, schemas: false, users: false };
  answers = {};
  vi.mocked(goto).mockClear();
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, init?: RequestInit) => {
      const key = `${init?.method ?? "GET"} ${url.split("?")[0]}`;
      return answers[key]?.() ?? answer(doc);
    }),
  );
});
// jsdom has no modal dialogs.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true;
};
HTMLDialogElement.prototype.close = function () {
  this.open = false;
};

/** The status regions as each was inserted, with the words it held then: a region read out
 * must arrive empty and gain its words after (D12). */
function watchStatus() {
  const seen: { el: Element; text: string }[] = [];
  const watch = new MutationObserver((records) => {
    for (const r of records)
      for (const n of r.addedNodes)
        if (n instanceof Element) for (const el of [n, ...n.querySelectorAll("[role=status]")]) if (el.getAttribute("role") === "status") seen.push({ el, text: el.textContent?.trim() ?? "" });
  });
  watch.observe(document.body, { childList: true, subtree: true });
  return { seen, stop: () => watch.disconnect() };
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  session.access = null;
});

test("the trashed view loads by id and shows Deleted", async () => {
  const status = watchStatus();
  render(Trashed);
  expect((await screen.findByRole("heading", { level: 1 })).textContent).toBe("Spring sale");
  expect(screen.getByText("Deleted 3h ago.")).toBeTruthy();
  // Said, and read out, before anyone tries to type into it (P28): its region arrives empty.
  await vi.waitFor(() => expect(screen.getByRole("status").textContent?.trim()).toBe("This is in the Trash. Restore it to edit."));
  status.stop();
  expect(status.seen.find((s) => s.el === screen.getByRole("status"))?.text).toBe("");
  expect((screen.getByRole("textbox", { name: "Title" }) as HTMLInputElement).readOnly).toBe(true);
  // S28 takes `select` only: no depth, no draft.
  expect(calls()).toEqual(["GET /api/posts/trash/a1"]);
});

test("Restore from the view lands on the edit screen", async () => {
  answers["POST /api/posts/trash/a1/restore"] = () => answer({ id: "a1", title: "Spring sale" });
  render(Trashed);
  (await screen.findByRole("button", { name: "Restore Spring sale" })).click();
  await vi.waitFor(() => expect(goto).toHaveBeenCalledWith("/admin/collections/posts/a1/", { state: { restored: "“Spring sale” is back." } }));
});

test("Delete permanently confirms, then goes back to the Trash", async () => {
  answers["DELETE /api/posts/trash/a1"] = () => answer(null, 204);
  render(Trashed);
  (await screen.findByRole("button", { name: "Delete permanently Spring sale" })).click();
  const dialog = await screen.findByRole("dialog", { name: "Permanently delete 1 document? This can't be undone." });
  within(dialog).getByRole("button", { name: "Delete permanently" }).click();
  await vi.waitFor(() => expect(goto).toHaveBeenCalledWith("/admin/collections/posts/?status=trash"));
  expect(calls()).toContain("DELETE /api/posts/trash/a1");
});

test("a refused restore opens RestoreProblem", async () => {
  answers["POST /api/posts/trash/a1/restore"] = () => answer({ title: "Validation failed", status: 422, errors: [{ path: "title", message: "the draft: must be unique" }] }, 422);
  render(Trashed);
  (await screen.findByRole("button", { name: "Restore Spring sale" })).click();
  const dialog = await screen.findByRole("dialog", { name: "Spring sale" });
  expect(within(dialog).getByRole("listitem").textContent?.replace(/\s+/g, " ").trim()).toBe("Title Draft must be unique");
  // Already the read-only view: nothing to open.
  expect(within(dialog).queryByRole("button", { name: "Open read only" })).toBeNull();
  expect(goto).not.toHaveBeenCalled();
});

test("a document not in the Trash says so with a way back", async () => {
  answers["GET /api/posts/trash/a1"] = () => answer({ title: "Not Found", status: 404 }, 404);
  render(Trashed);
  expect(await screen.findByText("That document isn't in the Trash.")).toBeTruthy();
  const back = screen.getAllByRole("link", { name: "Trash" }).at(-1)!;
  expect(back.getAttribute("href")).toBe("/admin/collections/posts/?status=trash");
  expect(screen.queryByRole("button", { name: /Restore/ })).toBeNull();
});

test("a failed load shows the error with Retry, and Retry reads again", async () => {
  let fail = true;
  answers["GET /api/posts/trash/a1"] = () => (fail ? answer({ title: "Server error", status: 500, detail: "The database is down." }, 500) : answer(doc));
  render(Trashed);
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain("The database is down.");
  fail = false;
  within(alert).getByRole("button", { name: "Try again" }).click();
  // The button goes with the banner; focus waits nearby, never on the page itself.
  expect(document.activeElement).not.toBe(document.body);
  const heading = await screen.findByRole("heading", { level: 1 });
  expect(heading.textContent).toBe("Spring sale");
  await vi.waitFor(() => expect(document.activeElement).toBe(heading));
});

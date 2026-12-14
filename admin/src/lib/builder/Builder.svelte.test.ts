// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ApiError } from "#lib/api/errors.ts";
import type { SchemaEntry } from "#lib/session.svelte.ts";
import Builder from "./Builder.svelte";

vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
vi.mock("$app/navigation", () => ({ beforeNavigate: vi.fn() }));
// The tab comes from the URL; a test that wants another sets it before rendering.
const at = vi.hoisted(() => ({ url: new URL("https://x.test/admin/content-types/edit/posts/") }));
vi.mock("$app/state", () => ({ page: at }));
const { request } = await import("#lib/api/client.ts");
const { beforeNavigate } = await import("$app/navigation");
type BeforeNavigate = Parameters<Parameters<typeof beforeNavigate>[0]>[0];

// jsdom has none; the editor view calls it on a row's selection.
beforeEach(() => {
  Element.prototype.scrollIntoView = vi.fn();
});
afterEach(() => {
  cleanup();
  at.url = new URL("https://x.test/admin/content-types/edit/posts/");
  vi.mocked(request).mockReset();
});

test("a type that isn't there shows not found, with a way back", async () => {
  vi.mocked(request).mockRejectedValue(new ApiError({ status: 404, title: "Not Found" }));
  render(Builder, { slug: "gone" });
  expect(await screen.findByRole("heading", { name: "There's no admin page at this address." })).toBeTruthy();
  expect(screen.getByRole("link", { name: "Content types" }).getAttribute("href")).toBe("/admin/content-types/");
});

test("any other failure shows the server's words", async () => {
  vi.mocked(request).mockRejectedValue(new ApiError({ status: 500, title: "Internal Server Error", detail: "It broke." }));
  render(Builder, { slug: "posts" });
  expect((await screen.findByRole("alert")).textContent).toContain("It broke.");
});

test("leaving aborts the loads", () => {
  const signals: AbortSignal[] = [];
  vi.mocked(request).mockImplementation((_m, _p, opts) => {
    signals.push(opts!.signal!);
    return new Promise(() => {});
  });
  const { unmount } = render(Builder, { slug: "posts" });
  expect(signals).toHaveLength(2);
  unmount();
  expect(signals.every((s) => s.aborted)).toBe(true);
});

test("a new type loads the other schemas too", async () => {
  vi.mocked(request).mockResolvedValue({ docs: [] });
  render(Builder, { kind: "global" });
  expect(vi.mocked(request).mock.calls.map(([, p]) => p)).toEqual(["/api/admin/collections"]);
  expect(await screen.findByRole("heading", { name: "Add new" })).toBeTruthy();
});

test("leaving with a dirty draft asks first; a clean one doesn't", async () => {
  const entry: SchemaEntry = {
    id: "posts",
    schemaVersion: 1,
    schema: { slug: "posts", labels: { singular: "Post", plural: "Posts" }, fields: [{ name: "title", type: "text", label: "Title" }] },
    builtin: false,
    dataOnly: [],
  };
  vi.mocked(request).mockImplementation(async (_m, path) => (path === "/api/admin/collections" ? { docs: [entry] } : entry) as never);
  render(Builder, { slug: "posts" });
  const guard = vi.mocked(beforeNavigate).mock.calls.at(-1)![0];
  const here = "https://x.test/admin/content-types/edit/posts/?tab=fields";
  const leave = (to = "https://x.test/admin/") => {
    const nav = { type: "link", from: { url: new URL(here) }, to: { url: new URL(to) }, cancel: vi.fn() } as unknown as BeforeNavigate;
    guard(nav);
    return nav.cancel;
  };
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
  await fireEvent.click(await screen.findByRole("button", { name: /^Title, / }));
  expect(leave()).not.toHaveBeenCalled();
  expect(confirm).not.toHaveBeenCalled();
  await fireEvent.input(screen.getByRole("textbox", { name: "Label" }), { target: { value: "Heading" } });
  expect(leave()).toHaveBeenCalled();
  expect(confirm).toHaveBeenCalledWith("Leave without saving? Your changes to Posts will be lost.");
  // Switching tabs isn't leaving.
  confirm.mockClear();
  expect(leave("https://x.test/admin/content-types/edit/posts/?tab=settings")).not.toHaveBeenCalled();
  expect(confirm).not.toHaveBeenCalled();
  confirm.mockReturnValue(true);
  expect(leave()).not.toHaveBeenCalled();
  // Closing the browser tab: the browser asks in its own words.
  confirm.mockClear();
  const nav = { type: "leave", cancel: vi.fn() } as unknown as BeforeNavigate;
  guard(nav);
  expect(nav.cancel).toHaveBeenCalled();
  expect(confirm).not.toHaveBeenCalled();
  confirm.mockRestore();
});

test("leaving a new type nobody has touched doesn't ask", async () => {
  vi.mocked(request).mockResolvedValue({ docs: [] });
  render(Builder, { kind: "global" });
  await screen.findByRole("heading", { name: "Add new" });
  const guard = vi.mocked(beforeNavigate).mock.calls.at(-1)![0];
  const nav = { type: "link", from: { url: new URL("https://x.test/admin/content-types/new/") }, to: { url: new URL("https://x.test/admin/") }, cancel: vi.fn() };
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
  guard(nav as unknown as BeforeNavigate);
  expect(nav.cancel).not.toHaveBeenCalled();
  expect(confirm).not.toHaveBeenCalled();
  confirm.mockRestore();
});

test("Edit field selects the row and moves focus there", async () => {
  const entry: SchemaEntry = {
    id: "posts",
    schemaVersion: 1,
    schema: { slug: "posts", labels: { singular: "Post", plural: "Posts" }, fields: [{ name: "title", type: "text", label: "Title" }] },
    builtin: false,
    dataOnly: [],
  };
  vi.mocked(request).mockImplementation(async (_m, path) => (path === "/api/admin/collections" ? { docs: [entry] } : entry) as never);
  render(Builder, { slug: "posts" });
  const view = await screen.findByRole("region", { name: "Editor view: how writers see Posts" });
  const edit = await within(view).findByRole("button", { name: "Edit field Title" });
  edit.focus();
  await fireEvent.click(edit);
  const row = screen.getByRole("button", { name: /^Title, / });
  await vi.waitFor(() => expect(document.activeElement).toBe(row));
  expect(row.getAttribute("aria-expanded")).toBe("true");
});

test("another content type starts the editor view afresh", async () => {
  const of = (slug: string, plural: string): SchemaEntry => ({
    id: slug,
    schemaVersion: 1,
    schema: { slug, labels: { singular: plural.slice(0, -1), plural }, fields: [{ name: "title", type: "text", label: "Title" }] },
    builtin: false,
    dataOnly: [],
  });
  const [posts, pages] = [of("posts", "Posts"), of("pages", "Pages")];
  vi.mocked(request).mockImplementation(async (_m, path) => (path === "/api/admin/collections" ? { docs: [posts, pages] } : path.endsWith("/pages") ? pages : posts) as never);
  const { rerender } = render(Builder, { slug: "posts" });
  const view = await screen.findByRole("region", { name: "Editor view: how writers see Posts" });
  await fireEvent.input(within(view).getByLabelText("Title"), { target: { value: "Typed" } });
  await rerender({ slug: "pages" });
  expect(await screen.findByRole("heading", { name: "Pages › Edit fields" })).toBeTruthy();
  expect(vi.mocked(request).mock.calls.map(([, p]) => p)).toContain("/api/admin/collections/pages");
  const next = await screen.findByRole("region", { name: "Editor view: how writers see Pages" });
  expect(within(next).getByRole("heading", { name: "Add new page" })).toBeTruthy();
  expect((within(next).getByLabelText("Title") as HTMLInputElement).value).toBe("");
});

test("a type-level error is named by its Settings section and links to its control", async () => {
  const entry: SchemaEntry = {
    id: "posts",
    schemaVersion: 1,
    schema: { slug: "posts", url: "blog/{title}", fields: [{ name: "title", type: "text", label: "Title" }] },
    builtin: false,
    dataOnly: [],
  };
  vi.mocked(request).mockImplementation(async (_m, path) => (path === "/api/admin/collections" ? { docs: [entry] } : entry) as never);
  render(Builder, { slug: "posts" });
  const link = await screen.findByRole("link", { name: /^Permalink: Start the URL/ });
  expect(link.getAttribute("href")).toBe("#setting-url");
});

test("upload fields pointing at a type without files link to its Hold files box", async () => {
  const media: SchemaEntry = { id: "media", schemaVersion: 1, schema: { slug: "media", fields: [] }, builtin: false, dataOnly: [] };
  const pages: SchemaEntry = {
    id: "pages",
    schemaVersion: 1,
    schema: { slug: "pages", fields: [{ name: "hero", type: "upload", relationTo: "media" }] },
    builtin: false,
    dataOnly: [],
  };
  vi.mocked(request).mockImplementation(async (_m, path) => (path === "/api/admin/collections" ? { docs: [media, pages] } : media) as never);
  render(Builder, { slug: "media" });
  const link = await screen.findByRole("link", { name: /^Files: Keep files on/ });
  expect(link.getAttribute("href")).toBe("#setting-upload");
});

test("refusing to turn files off says why in the live region", async () => {
  at.url = new URL("https://x.test/admin/content-types/edit/media/?tab=settings");
  const media: SchemaEntry = { id: "media", schemaVersion: 1, schema: { slug: "media", upload: true, fields: [] }, builtin: false, dataOnly: [] };
  const pages: SchemaEntry = {
    id: "pages",
    schemaVersion: 1,
    schema: { slug: "pages", labels: { plural: "Pages", singular: "Page" }, fields: [{ name: "hero", type: "upload", relationTo: "media" }] },
    builtin: false,
    dataOnly: [],
  };
  vi.mocked(request).mockImplementation(async (_m, path) => (path === "/api/admin/collections" ? { docs: [media, pages] } : path === "/api/admin/uploads" ? { storages: [], maxFileSize: 1, maxPixels: 1 } : media) as never);
  render(Builder, { slug: "media" });
  await fireEvent.click(await screen.findByRole("checkbox", { name: "Hold files" }));
  await vi.waitFor(() =>
    expect(document.querySelector("main [role=status].vh, [role=status].vh")?.textContent).toBe(
      "Files stay on while these fields take files from here: Pages › Hero. Change those first.",
    ),
  );
});

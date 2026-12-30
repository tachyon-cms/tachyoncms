// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { ApiError } from "#lib/api/errors.ts";
import type { SchemaEntry } from "#lib/session.svelte.ts";
import Builder from "./Builder.svelte";

vi.mock("#lib/api/client.ts", async (load) => ({ ...(await load<object>()), request: vi.fn() }));
vi.mock("#lib/session.svelte.ts", async (load) => ({ ...(await load<object>()), loadSession: vi.fn(async () => "ok"), announceSchemas: vi.fn() }));
vi.mock("$app/navigation", () => ({ beforeNavigate: vi.fn(), goto: vi.fn() }));
// The tab comes from the URL; a test that wants another sets it before rendering.
const at = vi.hoisted(() => ({ url: new URL("https://x.test/admin/content-types/edit/posts/") }));
vi.mock("$app/state", () => ({ page: at }));
const { request } = await import("#lib/api/client.ts");
// The component imports this on first use. Loaded here, a slow runner compiling it can't
// outlast a findBy wait.
await import("./ReviewDialog.svelte");
const { beforeNavigate, goto } = await import("$app/navigation");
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

const twoFields = (extra: Partial<SchemaEntry> = {}): SchemaEntry => ({
  id: "posts",
  schemaVersion: 1,
  schema: {
    slug: "posts",
    labels: { singular: "Post", plural: "Posts" },
    fields: [
      { name: "title", type: "text", label: "Title" },
      { name: "excerpt", type: "text", label: "Excerpt" },
    ],
  },
  builtin: false,
  dataOnly: [],
  ...extra,
});

test("a clean draft has nothing to review", async () => {
  const entry = twoFields();
  vi.mocked(request).mockImplementation(async (_m, path) => (path === "/api/admin/collections" ? { docs: [entry] } : entry) as never);
  render(Builder, { slug: "posts" });
  const button = await screen.findByRole("button", { name: "No changes" });
  expect((button as HTMLButtonElement).disabled).toBe(true);
});

test("a 422 lands on the row and opens it", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  const entry = twoFields();
  vi.mocked(request).mockImplementation(async (m, path) => {
    if (m === "POST") throw new ApiError({ status: 422, title: "Unprocessable", errors: [{ path: "fields.1.maxLength", message: "must be at least 1" }, { path: "access.read", message: "names an unknown field" }] });
    return (path === "/api/admin/collections" ? { docs: [entry] } : entry) as never;
  });
  render(Builder, { slug: "posts" });
  await fireEvent.click(await screen.findByRole("button", { name: /^Title, / }));
  await fireEvent.input(screen.getByRole("textbox", { name: "Label" }), { target: { value: "Heading" } });
  await fireEvent.click(screen.getByRole("button", { name: "Review and save" }));
  const link = await screen.findByRole("link", { name: "Excerpt: must be at least 1" });
  expect(link).toBeTruthy();
  expect(screen.getByText("access.read: names an unknown field")).toBeTruthy();
  expect(screen.getByRole("button", { name: /^Excerpt, / }).getAttribute("aria-expanded")).toBe("true");
  expect(screen.queryByRole("dialog")).toBeNull();
  await vi.waitFor(() => expect(document.activeElement?.classList.contains("summary")).toBe(true));
  // The error stays with its field when the field moves.
  await fireEvent.click(screen.getByRole("button", { name: "Move Excerpt up" }));
  expect(screen.getByRole("link", { name: "Excerpt: must be at least 1" })).toBeTruthy();
});

test("a slug made from a field with a read rule is refused on the slug, or on the rule", async () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  // Stored before the server refused it: the slug's source has a read rule.
  const entry = twoFields();
  entry.schema.fields = [
    { name: "secret", type: "text", label: "Secret", access: { read: { role: ["admin"] } } },
    { name: "title", type: "text", label: "Title" },
    { name: "slug", type: "slug", label: "Slug", from: "secret" },
  ];
  const refused = "This slug can't be made from secret, which some people can't read: its value would show in the slug.";
  vi.mocked(request).mockImplementation(async (m, path) => {
    if (m === "POST") throw new ApiError({ status: 422, title: "Unprocessable", errors: [{ path: "fields.2.from", message: refused }, { path: "fields.0.access.read", message: refused }] });
    return (path === "/api/admin/collections" ? { docs: [entry] } : entry) as never;
  });
  render(Builder, { slug: "posts" });
  await fireEvent.click(await screen.findByRole("button", { name: /^Title, / }));
  await fireEvent.input(screen.getByRole("textbox", { name: "Label" }), { target: { value: "Heading" } });
  await fireEvent.click(screen.getByRole("button", { name: "Review and save" }));
  expect(await screen.findByRole("link", { name: `Slug: ${refused}` })).toBeTruthy();
  expect(screen.getByRole("link", { name: `Secret: ${refused}` })).toBeTruthy();
  // The slug's settings, where its source can be changed, open with it.
  expect(screen.getByRole("button", { name: /^Slug, / }).getAttribute("aria-expanded")).toBe("true");
});

test("a type with a change running opens read-only and reloads when it ends", async () => {
  vi.useFakeTimers();
  const running = twoFields({ pendingJob: { id: "j1", kind: "schema_change", state: "running", runAt: "2026-12-08T10:42:00Z" } });
  const after = twoFields({ schemaVersion: 2 });
  let gets = 0;
  vi.mocked(request).mockImplementation(async (_m, path) => {
    if (path === "/api/admin/collections") return { docs: [running] } as never;
    if (path === "/api/admin/jobs/j1") return { id: "j1", kind: "schema_change", state: "done", attempts: 1, runAt: "", finishedAt: "", result: {} } as never;
    return (gets++ ? after : running) as never;
  });
  render(Builder, { slug: "posts" });
  await vi.advanceTimersByTimeAsync(0);
  const time = new Date("2026-12-08T10:42:00Z").toLocaleTimeString("en", { hour: "numeric", minute: "2-digit" });
  expect(screen.getByText(`A change to Posts is running (started ${time}). You can edit once it's done.`)).toBeTruthy();
  // Rows still open, so their settings can be read; only what edits is held.
  const title = screen.getByRole("button", { name: /^Title, / });
  expect(title.matches(":disabled")).toBe(false);
  await fireEvent.click(title);
  expect(title.getAttribute("aria-expanded")).toBe("true");
  expect(screen.getByRole("textbox", { name: "Label" }).matches(":disabled")).toBe(true);
  expect(screen.getByRole("button", { name: "Move Excerpt up" }).matches(":disabled")).toBe(true);
  expect(screen.getByRole("button", { name: "More: Title" }).matches(":disabled")).toBe(true);
  expect(screen.getByRole("button", { name: "Add field" }).matches(":disabled")).toBe(true);
  await fireEvent.click(title);
  expect(title.getAttribute("aria-expanded")).toBe("false");
  // Dragging is held too, though the handle isn't a form control.
  Element.prototype.setPointerCapture = vi.fn();
  const handle = document.querySelector("li[data-row] .handle")!;
  await fireEvent.pointerDown(handle, { button: 0, pointerId: 1 });
  expect(document.querySelector("li.dragging")).toBeNull();
  await vi.advanceTimersByTimeAsync(1000);
  expect(gets).toBe(2);
  expect(screen.queryByText(/is running/)).toBeNull();
  vi.useRealTimers();
});

const dialogs = () => {
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
};
const removal = { diff: { changes: [{ type: "removed", path: "excerpt", kind: "text" }] }, documents: 3, invalid: 0, examples: [], duplicates: [], needsConfirmation: true, cleared: 0, indexes: { create: [], drop: [] }, pruned: 0, holdingFiles: 0, holding: { excerpt: 3 } };
/** Posts open in the builder with Excerpt deleted, its review on screen. */
async function reviewing(answer: (m: string, path: string) => unknown) {
  dialogs();
  const entry = twoFields();
  vi.mocked(request).mockImplementation(async (m, path) => {
    const a = answer(m, path);
    if (a !== undefined) return a as never;
    return (path === "/api/admin/collections" ? { docs: [entry] } : entry) as never;
  });
  const view = render(Builder, { slug: "posts" });
  await fireEvent.click(await screen.findByRole("button", { name: "More: Excerpt" }));
  await fireEvent.click(screen.getByRole("button", { name: "Delete" }));
  await fireEvent.click(screen.getByRole("button", { name: "Review and save" }));
  return view;
}

test("this tab's own running save holds the builder read-only", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  const job = { id: "j1", kind: "schema_change", state: "running", attempts: 0, runAt: "2026-12-08T10:42:00Z", finishedAt: null, result: null };
  await reviewing((m, path) => (m === "POST" ? removal : m === "PUT" ? { job } : path.startsWith("/api/admin/jobs/") ? job : undefined));
  await fireEvent.click(await screen.findByRole("button", { name: "Delete Excerpt from 3 posts and save" }));
  await fireEvent.click(await screen.findByRole("button", { name: "Close" }));
  expect(screen.getByRole("button", { name: /^Title, / }).matches(":disabled")).toBe(false);
  expect(screen.getByRole("button", { name: "More: Title" }).matches(":disabled")).toBe(true);
  expect(screen.getByRole("button", { name: "Add field" }).matches(":disabled")).toBe(true);
  // Excerpt's Undo too: undoing it would edit the draft the job is saving.
  expect(screen.getByRole("button", { name: /Undo/ }).matches(":disabled")).toBe(true);
  expect((screen.getByRole("button", { name: "Review and save" }) as HTMLButtonElement).disabled).toBe(true);
  // The draft is on its way to the server, so leaving loses nothing and doesn't ask (D12).
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
  const nav = { type: "link", from: { url: new URL("https://x.test/admin/content-types/edit/posts/") }, to: { url: new URL("https://x.test/admin/") }, cancel: vi.fn() };
  vi.mocked(beforeNavigate).mock.calls.at(-1)![0](nav as unknown as BeforeNavigate);
  expect(nav.cancel).not.toHaveBeenCalled();
  expect(confirm).not.toHaveBeenCalled();
  confirm.mockRestore();
  vi.useRealTimers();
});

test("a save is said once, by the banner that takes focus", async () => {
  const saved = { ...twoFields({ schemaVersion: 2 }), schema: { ...twoFields().schema, fields: [{ name: "title", type: "text", label: "Title" }] } };
  await reviewing((m) => (m === "POST" ? removal : m === "PUT" ? { collection: saved, preview: removal } : undefined));
  await fireEvent.click(await screen.findByRole("button", { name: "Delete Excerpt from 3 posts and save" }));
  const banner = await screen.findByText("Saved. Posts now has 1 field.");
  await vi.waitFor(() => expect(document.activeElement?.contains(banner)).toBe(true));
  expect(document.querySelector("main > section > .vh")?.textContent).not.toContain("Saved");
});

test("reloading their version leaves focus on the heading", async () => {
  const theirs = twoFields({ schemaVersion: 3 });
  theirs.schema = { ...theirs.schema, fields: [{ name: "title", type: "text", label: "Title" }, { name: "rating", type: "number", label: "Rating" }] };
  let gets = 0;
  await reviewing((m, path) => {
    if (m === "POST") throw new ApiError({ status: 409, title: "Conflict", code: "stale" });
    if (path === "/api/admin/collections/posts" && gets++) return theirs;
  });
  vi.spyOn(window, "confirm").mockReturnValue(true);
  await fireEvent.click(await screen.findByRole("button", { name: "Reload their version" }));
  await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1 })));
  expect(screen.getByRole("button", { name: /^Rating, / })).toBeTruthy();
});

test("a running change's follow, cut short by another type, doesn't load again", async () => {
  vi.useFakeTimers();
  const running = twoFields({ pendingJob: { id: "j1", kind: "schema_change", state: "running", runAt: "2026-12-08T10:42:00Z" } });
  const pages = { ...twoFields(), id: "pages", schema: { ...twoFields().schema, slug: "pages" } };
  vi.mocked(request).mockImplementation(async (_m, path) => {
    if (path === "/api/admin/collections") return { docs: [running, pages] } as never;
    return (path.endsWith("/pages") ? pages : running) as never;
  });
  const { rerender } = render(Builder, { slug: "posts" });
  await vi.advanceTimersByTimeAsync(0);
  await rerender({ slug: "pages" });
  await vi.advanceTimersByTimeAsync(2000);
  expect(vi.mocked(request).mock.calls.filter(([, p]) => p === "/api/admin/collections/pages")).toHaveLength(1);
  vi.useRealTimers();
});

test("the Settings tab is held read-only while a change runs", async () => {
  at.url = new URL("https://x.test/admin/content-types/edit/posts/?tab=settings");
  const running = twoFields({ pendingJob: { id: "j1", kind: "schema_change", state: "running", runAt: "2026-12-08T10:42:00Z" } });
  vi.mocked(request).mockImplementation(async (_m, path) => (path === "/api/admin/collections" ? { docs: [running] } : path.startsWith("/api/admin/jobs/") ? new Promise(() => {}) : running) as never);
  render(Builder, { slug: "posts" });
  const singular = await screen.findByRole("textbox", { name: "Singular" });
  expect(singular.matches(":disabled")).toBe(true);
});

test("an Add field dialog open when a change starts running refuses the add", async () => {
  const job = { id: "j1", kind: "schema_preview", state: "queued", attempts: 0, runAt: "2026-12-08T10:42:00Z", finishedAt: null, result: null };
  dialogs();
  const entry = twoFields();
  vi.mocked(request).mockImplementation(async (m, path) => {
    if (m === "POST") return { job } as never;
    if (path.startsWith("/api/admin/jobs/")) return new Promise(() => {}) as never;
    return (path === "/api/admin/collections" ? { docs: [entry] } : entry) as never;
  });
  render(Builder, { slug: "posts" });
  await fireEvent.click(await screen.findByRole("button", { name: /^Title, / }));
  await fireEvent.input(screen.getByRole("textbox", { name: "Label" }), { target: { value: "Heading" } });
  await fireEvent.click(screen.getAllByRole("button", { name: "Add field" }).at(-1)!);
  const adding = screen.getByRole("dialog", { name: "Add a field to Posts" });
  // jsdom doesn't make the page inert behind a modal, so the review can start underneath it.
  await fireEvent.click(screen.getByRole("button", { name: "Review and save" }));
  expect(await within(adding).findByRole("alert")).toBeTruthy();
});

test("an unsaved draft stays on the create route and moves to edit/ once created", async () => {
  at.url = new URL("https://x.test/admin/content-types/new/?kind=collection");
  const stored: SchemaEntry = {
    id: "c1",
    schemaVersion: 1,
    schema: { slug: "products", labels: { singular: "Product", plural: "Products" }, admin: { useAsTitle: "title" }, fields: [{ name: "title", type: "text", label: "Title", required: true }] },
    builtin: false,
    dataOnly: [],
  };
  const posts = { ...stored, schema: { slug: "posts", fields: [] } };
  vi.mocked(request).mockImplementation(async (method, path) => (method === "POST" ? stored : path === "/api/admin/collections" ? { docs: [posts] } : Promise.reject(new Error(`unexpected ${path}`))) as never);
  render(Builder, { kind: "collection" });
  const plural = await screen.findByRole("textbox", { name: "Plural name" });
  const slug = screen.getByRole("textbox", { name: "Slug" });
  // Taken, then reserved, as typed; the button waits for a slug the server would take.
  await fireEvent.input(plural, { target: { value: "Posts" } });
  expect((slug as HTMLInputElement).value).toBe("posts");
  expect(screen.getByText("There's already a content type called posts.")).toBeTruthy();
  expect(screen.getByRole("button", { name: "Create and add fields" }).hasAttribute("disabled")).toBe(true);
  await fireEvent.input(plural, { target: { value: "Blocks" } });
  expect(screen.getByText("The server keeps this slug for itself, so pick another")).toBeTruthy();
  await fireEvent.input(plural, { target: { value: "Products" } });
  await fireEvent.input(screen.getByRole("textbox", { name: "Singular name" }), { target: { value: "Product" } });
  expect((slug as HTMLInputElement).value).toBe("products");
  await fireEvent.click(screen.getByRole("button", { name: "Create and add fields" }));
  expect(await screen.findByRole("heading", { level: 1, name: "Products › Edit fields" })).toBeTruthy();
  expect(screen.getByRole("button", { name: /^Title, / })).toBeTruthy();
  await fireEvent.click(screen.getByRole("button", { name: "Review and save" }));
  const dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByText("Creates Products with 1 field.")).toBeTruthy();
  // Nothing sent for the review, and never a GET of a slug that isn't saved yet.
  expect(vi.mocked(request).mock.calls.map(([m, p]) => `${m} ${p}`)).toEqual(["GET /api/admin/collections"]);
  await fireEvent.click(within(dialog).getByRole("button", { name: "Create Products" }));
  await vi.waitFor(() => expect(goto).toHaveBeenCalledWith("/admin/content-types/edit/products/"));
  expect(vi.mocked(request).mock.calls.map(([m, p]) => `${m} ${p}`)).toEqual(["GET /api/admin/collections", "POST /api/admin/collections"]);
  const { loadSession } = await import("#lib/session.svelte.ts");
  expect(loadSession).toHaveBeenCalled();
});

test("leaving a new type after its names form asks, though nothing else changed", async () => {
  at.url = new URL("https://x.test/admin/content-types/new/?kind=global");
  vi.mocked(request).mockResolvedValue({ docs: [] });
  render(Builder, { kind: "global" });
  await fireEvent.input(await screen.findByRole("textbox", { name: "Name" }), { target: { value: "Site settings" } });
  await fireEvent.click(screen.getByRole("button", { name: "Create and add fields" }));
  await screen.findByRole("heading", { level: 1, name: "Site settings › Edit fields" });
  const guard = vi.mocked(beforeNavigate).mock.calls.at(-1)![0];
  const nav = { type: "link", from: { url: new URL("https://x.test/admin/content-types/new/") }, to: { url: new URL("https://x.test/admin/") }, cancel: vi.fn() };
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
  guard(nav as unknown as BeforeNavigate);
  expect(confirm).toHaveBeenCalledWith("Leave without saving? Your changes to Site settings will be lost.");
  expect(nav.cancel).toHaveBeenCalled();
  confirm.mockRestore();
});

test("the names form says why it can't go on, and a cleared slug is derived again", async () => {
  at.url = new URL("https://x.test/admin/content-types/new/?kind=collection");
  vi.mocked(request).mockResolvedValue({ docs: [] });
  render(Builder, { kind: "collection" });
  const plural = await screen.findByRole("textbox", { name: "Plural name" });
  const slug = screen.getByRole("textbox", { name: "Slug" }) as HTMLInputElement;
  const go = screen.getByRole("button", { name: "Create and add fields" });
  // A name with no letters to make a slug from says so.
  await fireEvent.input(plural, { target: { value: "日本語" } });
  expect(slug.value).toBe("");
  expect(screen.getByText(/^Start the slug with a lowercase letter/)).toBeTruthy();
  expect(go.hasAttribute("disabled")).toBe(true);
  // Both names are needed for a collection.
  await fireEvent.input(plural, { target: { value: "Products" } });
  expect(go.hasAttribute("disabled")).toBe(true);
  await fireEvent.input(screen.getByRole("textbox", { name: "Singular name" }), { target: { value: "Product" } });
  expect(go.hasAttribute("disabled")).toBe(false);
  // Typed over, then cleared: the name's slug again.
  await fireEvent.input(slug, { target: { value: "goods" } });
  expect(slug.value).toBe("goods");
  await fireEvent.input(slug, { target: { value: "" } });
  expect(slug.value).toBe("products");
  // On new/, the tabs stay on new/ until it's saved.
  await fireEvent.click(go);
  await screen.findByRole("heading", { level: 1, name: "Products › Edit fields" });
  expect(screen.getByRole("link", { name: "Settings" }).getAttribute("href")).toBe("/admin/content-types/new/?kind=collection&tab=settings");
  expect(screen.getByRole("link", { name: "Fields" }).getAttribute("href")).toBe("/admin/content-types/new/?kind=collection&tab=fields");
});

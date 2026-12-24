// @vitest-environment jsdom
import { cleanup, fireEvent, screen, within } from "@testing-library/svelte";
import { SvelteMap } from "svelte/reactivity";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { type Access, type SchemaEntry, session } from "#lib/session.svelte.ts";
import { searchQuery } from "./relationship.ts";
import { renderField } from "./test-utils.svelte.ts";

/** Just enough of XMLHttpRequest for an upload: every one is stored at once as `made`. */
let made: Record<string, unknown> = {};
class StoredXhr {
  status = 201;
  responseText = "";
  upload: { onprogress?: (e: ProgressEvent) => void; onload?: (e: ProgressEvent) => void } = {};
  onload?: () => void;
  open() {}
  setRequestHeader() {}
  getResponseHeader(name: string) {
    return name.toLowerCase() === "content-type" ? "application/json" : null;
  }
  abort() {}
  send() {
    this.responseText = JSON.stringify(made);
    setTimeout(() => this.onload?.());
  }
}

const P1 = "0193a5b2-7c1d-7000-8000-0000000000b1";
const P2 = "0193a5b2-7c1d-7000-8000-0000000000b2";
const F1 = "0193a5b2-7c1d-7000-8000-0000000000c1";

const pics = (upload: Record<string, unknown> = {}, admin: Record<string, unknown> = {}): SchemaEntry => ({
  id: "pics",
  schemaVersion: 1,
  builtin: false,
  schema: { slug: "pics", labels: { singular: "Picture", plural: "Pictures" }, admin, fields: [{ name: "alt", type: "text" }], folders: true, upload: { mimeTypes: ["image/*"], ...upload } },
  dataOnly: [{ name: "filename", type: "text", builtin: true }],
});
const ACCESS = {
  collections: {
    pics: { read: true, create: true, update: true, delete: true, fields: { alt: { read: true, create: true, update: true }, filename: { read: true }, folder: { read: true, create: true, update: true } } },
    folders: { read: true, create: true, update: true, delete: true, fields: {} },
  },
  globals: {},
  schemas: true,
  users: true,
} as unknown as Access;

let urls: string[] = [];
// The answer to a GET by its path, or the default list.
let answers: Record<string, () => Promise<Response>> = {};
const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
const files = [
  { id: P1, filename: "cat.png", alt: "A cat", mimeType: "image/png", thumbnailURL: "/f/cat-t.png" },
  { id: P2, filename: "dog.png", alt: "A dog", mimeType: "image/png", thumbnailURL: "/f/dog-t.png" },
];

beforeEach(() => {
  urls = [];
  answers = {};
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function () {
    this.open = false;
  };
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      const u = decodeURIComponent(url);
      urls.push(u);
      const own = Object.entries(answers).find(([k]) => u.includes(k));
      if (own) return own[1]();
      if (u.startsWith("/api/folders")) return json({ docs: [{ id: F1, name: "Pets" }], totalDocs: 1 });
      return json({ docs: files, totalDocs: 2, hasNextPage: false });
    }),
  );
  Object.assign(session, { access: structuredClone(ACCESS), schemas: [pics()] });
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  Object.assign(session, { access: null, schemas: [] });
});

const links = () => new SvelteMap([[`pics:${P1}`, { title: "cat.png", thumbnail: "/f/cat-t.png" }]]);

test("chosen files show their thumbnails with displayPreview, from the field or else the collection", () => {
  renderField("upload", { relationTo: "pics", displayPreview: true }, P1, { links: links() });
  const item = screen.getByRole("listitem");
  expect(within(item).getByRole("link", { name: "cat.png" })).toBeTruthy();
  expect(item.querySelector("img")?.getAttribute("src")).toBe("/f/cat-t.png");
  cleanup();
  session.schemas = [pics({ displayPreview: true })];
  renderField("upload", { relationTo: "pics" }, P1, { links: links() });
  expect(screen.getByRole("listitem").querySelector("img")).toBeTruthy();
  cleanup();
  // The field's own false wins over the collection's true.
  renderField("upload", { relationTo: "pics", displayPreview: false }, P1, { links: links() });
  expect(screen.getByRole("listitem").querySelector("img")).toBeNull();
});

test("the search goes by filename when the collection has no title of its own", () => {
  const q = searchQuery({ name: "f", type: "upload", relationTo: "pics" }, "pics", "ca", session.schemas);
  expect(q.where).toEqual({ filename: { like: "ca" } });
  // The thumbnail is worked out from the file's fields, so the whole document is read.
  expect(q.select).toBeUndefined();
});

test("the library asks the server for what the field takes, drafts only where the form saves them", async () => {
  // Pictures have drafts the caller may read, but a post (no drafts) links only to what's published.
  session.schemas[0].schema.versions = { drafts: true };
  (session.access!.collections.pics as { readDrafts?: boolean }).readDrafts = true;
  session.schemas = [...session.schemas, { id: "posts", schemaVersion: 1, builtin: false, schema: { slug: "posts", fields: [] }, dataOnly: [] }];
  const cover = { name: "cover", type: "upload", relationTo: "pics" };
  renderField("upload", { ...cover, filterOptions: { alt: { exists: true } } }, null, { path: "cover", doc: true, fields: [cover], context: { source: "posts" } });
  await fireEvent.click(screen.getByRole("button", { name: "Choose from library" }));
  await screen.findByRole("dialog", { name: "Choose from pictures" });
  await vi.waitFor(() => expect(urls.find((u) => u.startsWith("/api/pics"))).toBeTruthy());
  const url = urls.find((u) => u.startsWith("/api/pics"))!;
  expect(url).toContain("linkedFrom=posts.cover");
  // The server applies the filter; the client's copy (an Editor has none) isn't sent.
  expect(url).not.toContain("alt][exists]");
  expect(url).not.toContain("draft=true");
});

test("Choose from library: a modal grid of files by name and alt; picking one closes it and focus returns", async () => {
  const { emitted } = renderField("upload", { relationTo: "pics", filterOptions: { alt: { exists: true } } }, null);
  const open = screen.getByRole("button", { name: "Choose from library" });
  open.focus();
  await fireEvent.click(open);
  const dialog = await screen.findByRole("dialog", { name: "Choose from pictures" });
  await vi.waitFor(() => expect(within(dialog).getAllByRole("button", { name: /\.png$/ })).toHaveLength(2));
  // Each file is named by its alt and its filename.
  expect(within(dialog).getAllByRole("button", { name: /\.png$/ }).map((b) => b.getAttribute("aria-label"))).toEqual(["A cat, cat.png", "A dog, dog.png"]);
  // The field's filterOptions narrow what's offered, newest first.
  expect(urls.find((u) => u.startsWith("/api/pics"))).toContain("where[and][1][alt][exists]=true");
  expect(within(dialog).getByRole("img", { name: "A cat" })).toBeTruthy();
  // Folders as buttons, named.
  expect(within(dialog).getByRole("button", { name: /Pets/ })).toBeTruthy();
  await fireEvent.click(within(dialog).getByRole("button", { name: "A cat, cat.png" }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(emitted()).toBe(P1);
  await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "Choose from library" })));
  expect(screen.getByRole("link", { name: "cat.png" })).toBeTruthy();
});

test("hasMany: the dialog stays open, chosen files can't be chosen twice, Done closes it", async () => {
  const { emitted } = renderField("upload", { relationTo: "pics", hasMany: true }, [P2], { links: new SvelteMap([[`pics:${P2}`, { title: "dog.png" }]]) });
  await fireEvent.click(screen.getByRole("button", { name: "Choose from library" }));
  const dialog = await screen.findByRole("dialog");
  await vi.waitFor(() => expect(within(dialog).getAllByRole("button", { name: /\.png/ })).toHaveLength(2));
  const dog = within(dialog).getByRole("button", { name: /dog\.png/ });
  expect(dog.getAttribute("aria-disabled")).toBe("true");
  expect(dog.getAttribute("aria-label")).toBe("A dog, dog.png, chosen");
  await fireEvent.click(within(dialog).getByRole("button", { name: "A cat, cat.png" }));
  expect(emitted()).toEqual([P2, P1]);
  expect(screen.getByRole("dialog")).toBeTruthy();
  await fireEvent.click(within(dialog).getByRole("button", { name: "Done" }));
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("Escape closes the dialog without choosing", async () => {
  const { emitted } = renderField("upload", { relationTo: "pics" }, null);
  await fireEvent.click(screen.getByRole("button", { name: "Choose from library" }));
  const dialog = await screen.findByRole("dialog");
  await fireEvent(dialog, new Event("cancel", { cancelable: true }));
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(emitted()).toBeNull();
});

test("closing the library gives focus back to its button after a click that didn't focus it (Safari)", async () => {
  renderField("upload", { relationTo: "pics" }, null);
  (document.activeElement as HTMLElement).blur();
  await fireEvent.click(screen.getByRole("button", { name: "Choose from library" }));
  await fireEvent(await screen.findByRole("dialog"), new Event("cancel", { cancelable: true }));
  await vi.waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "Choose from library" })));
});

test("read-only: the files as links, no library", () => {
  renderField("upload", { relationTo: "pics" }, P1, { readOnly: true, links: links() });
  expect(screen.getByRole("link", { name: "cat.png" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Choose from library" })).toBeNull();
});

test("a library pick is titled as a search pick is: by the collection's title", async () => {
  session.schemas = [pics({}, { useAsTitle: "alt" })];
  renderField("upload", { relationTo: "pics" }, null);
  await fireEvent.click(screen.getByRole("button", { name: "Choose from library" }));
  const dialog = await screen.findByRole("dialog");
  await fireEvent.click(await within(dialog).findByRole("button", { name: "A cat, cat.png" }));
  expect(screen.getByRole("link", { name: "A cat" })).toBeTruthy();
});

test("a file uploaded in the dialog is chosen: a single field closes, hasMany stays", async () => {
  made = { id: P2, filename: "new.png", alt: "New", thumbnailURL: "/f/new-t.png" };
  vi.stubGlobal("XMLHttpRequest", StoredXhr);
  const { emitted } = renderField("upload", { relationTo: "pics" }, null);
  await fireEvent.click(screen.getByRole("button", { name: "Choose from library" }));
  const dialog = await screen.findByRole("dialog");
  await fireEvent.click(within(dialog).getByRole("button", { name: "Upload new" }));
  const input = dialog.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { value: [new File(["x"], "new.png", { type: "image/png" })], configurable: true });
  await fireEvent.change(input);
  await vi.waitFor(() => expect(emitted()).toBe(P2));
  expect(screen.queryByRole("dialog")).toBeNull();
  cleanup();
  const many = renderField("upload", { relationTo: "pics", hasMany: true }, [P1], { links: links() });
  await fireEvent.click(screen.getByRole("button", { name: "Choose from library" }));
  const again = await screen.findByRole("dialog");
  await fireEvent.click(within(again).getByRole("button", { name: "Upload new" }));
  const box = again.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(box, "files", { value: [new File(["x"], "new.png", { type: "image/png" })], configurable: true });
  await fireEvent.change(box);
  await vi.waitFor(() => expect(many.emitted()).toEqual([P1, P2]));
  expect(screen.getByRole("dialog")).toBeTruthy();
});

test("Show more for one folder never lands in another opened meanwhile", async () => {
  const page = (n: number, prefix: string) =>
    Array.from({ length: n }, (_, i) => ({ id: `0193a5b2-7c1d-7000-8000-${prefix}${String(i).padStart(12 - prefix.length, "0")}`, filename: `${prefix}${i}.png` }));
  let release: () => void = () => {};
  answers["/api/pics?"] = async () => {
    const u = urls.at(-1)!;
    if (u.includes("page=2")) {
      await new Promise<void>((r) => (release = r));
      return json({ docs: page(2, "aa"), totalDocs: 26 });
    }
    if (u.includes(F1)) return json({ docs: page(1, "bb"), totalDocs: 1 });
    return json({ docs: page(24, "aa"), totalDocs: 26 });
  };
  answers[`/api/folders/${F1}`] = async () => json({ id: F1, name: "Pets" });
  renderField("upload", { relationTo: "pics" }, null);
  await fireEvent.click(screen.getByRole("button", { name: "Choose from library" }));
  const dialog = await screen.findByRole("dialog");
  await fireEvent.click(await within(dialog).findByRole("button", { name: "Show more" }));
  await fireEvent.click(within(dialog).getByRole("button", { name: /Pets/ }));
  await vi.waitFor(() => expect(within(dialog).getAllByRole("button", { name: /bb0\.png/ })).toHaveLength(1));
  release();
  await new Promise((r) => setTimeout(r, 20));
  expect(within(dialog).queryAllByRole("button", { name: /aa\d+\.png/ })).toHaveLength(0);
});

test("hasMany: the pick that reaches maxRows closes the dialog", async () => {
  const { emitted } = renderField("upload", { relationTo: "pics", hasMany: true, maxRows: 2 }, [P2], { links: new SvelteMap([[`pics:${P2}`, { title: "dog.png" }]]) });
  await fireEvent.click(screen.getByRole("button", { name: "Choose from library" }));
  const dialog = await screen.findByRole("dialog");
  await fireEvent.click(await within(dialog).findByRole("button", { name: "A cat, cat.png" }));
  expect(emitted()).toEqual([P2, P1]);
  expect(screen.queryByRole("dialog")).toBeNull();
});

test("Show more that lands after an upload re-read the files is dropped", async () => {
  const page = (n: number, prefix: string) =>
    Array.from({ length: n }, (_, i) => ({ id: `0193a5b2-7c1d-7000-8000-${prefix}${String(i).padStart(12 - prefix.length, "0")}`, filename: `${prefix}${i}.png` }));
  let release: () => void = () => {};
  answers["/api/pics?"] = async () => {
    if (urls.at(-1)!.includes("page=2")) {
      await new Promise<void>((r) => (release = r));
      return json({ docs: page(2, "cc"), totalDocs: 26 });
    }
    return json({ docs: page(24, "aa"), totalDocs: 26 });
  };
  made = { id: P2, filename: "new.png" };
  vi.stubGlobal("XMLHttpRequest", StoredXhr);
  renderField("upload", { relationTo: "pics", hasMany: true }, [], {});
  await fireEvent.click(screen.getByRole("button", { name: "Choose from library" }));
  const dialog = await screen.findByRole("dialog");
  await fireEvent.click(await within(dialog).findByRole("button", { name: "Show more" }));
  // An upload reads the first page again, with the same query.
  await fireEvent.click(within(dialog).getByRole("button", { name: "Upload new" }));
  const input = dialog.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { value: [new File(["x"], "new.png", { type: "image/png" })], configurable: true });
  await fireEvent.change(input);
  await vi.waitFor(() => expect(urls.filter((u) => u.startsWith("/api/pics?") && !u.includes("page=2")).length).toBeGreaterThan(1));
  await new Promise((r) => setTimeout(r, 20));
  release();
  await new Promise((r) => setTimeout(r, 20));
  expect(within(dialog).queryAllByRole("button", { name: /cc\d+\.png/ })).toHaveLength(0);
});

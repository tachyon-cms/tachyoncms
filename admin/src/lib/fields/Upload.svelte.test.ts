// @vitest-environment jsdom
import { cleanup, fireEvent, screen, within } from "@testing-library/svelte";
import { SvelteMap } from "svelte/reactivity";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { type Access, type SchemaEntry, session } from "#lib/session.svelte.ts";
import { searchQuery } from "./relationship.ts";
import { renderField } from "./test-utils.svelte.ts";

const P1 = "0193a5b2-7c1d-7000-8000-0000000000b1";
const P2 = "0193a5b2-7c1d-7000-8000-0000000000b2";
const F1 = "0193a5b2-7c1d-7000-8000-0000000000c1";

const pics = (upload: Record<string, unknown> = {}): SchemaEntry => ({
  id: "pics",
  schemaVersion: 1,
  builtin: false,
  schema: { slug: "pics", labels: { singular: "Picture", plural: "Pictures" }, fields: [{ name: "alt", type: "text" }], folders: true, upload: { mimeTypes: ["image/*"], ...upload } },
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
const json = (body: unknown) => new Response(JSON.stringify(body), { status: 200, headers: { "content-type": "application/json" } });
const files = [
  { id: P1, filename: "cat.png", alt: "A cat", mimeType: "image/png", thumbnailURL: "/f/cat-t.png" },
  { id: P2, filename: "dog.png", alt: "A dog", mimeType: "image/png", thumbnailURL: "/f/dog-t.png" },
];

beforeEach(() => {
  urls = [];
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
  const q = searchQuery({ name: "f", type: "upload", relationTo: "pics" }, "pics", "ca");
  expect(q.where).toEqual({ filename: { like: "ca" } });
  // The thumbnail is worked out from the file's fields, so the whole document is read.
  expect(q.select).toBeUndefined();
});

test("Choose from library: a modal grid of files by name and alt; picking one closes it and focus returns", async () => {
  const { emitted } = renderField("upload", { relationTo: "pics", filterOptions: { alt: { exists: true } } }, null);
  const open = screen.getByRole("button", { name: "Choose from library" });
  open.focus();
  await fireEvent.click(open);
  const dialog = await screen.findByRole("dialog", { name: "Choose from pictures" });
  await vi.waitFor(() => expect(within(dialog).getAllByRole("button", { name: /\.png$/ })).toHaveLength(2));
  // The field's filterOptions narrow what's offered, newest first.
  expect(urls.find((u) => u.startsWith("/api/pics"))).toContain("where[and][1][alt][exists]=true");
  expect(within(dialog).getByRole("img", { name: "A cat" })).toBeTruthy();
  // Folders as buttons, named.
  expect(within(dialog).getByRole("button", { name: /Pets/ })).toBeTruthy();
  await fireEvent.click(within(dialog).getByRole("button", { name: "cat.png" }));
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
  expect(within(dialog).getByRole("button", { name: /dog\.png/ }).getAttribute("aria-disabled")).toBe("true");
  await fireEvent.click(within(dialog).getByRole("button", { name: "cat.png" }));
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

test("read-only: the files as links, no library", () => {
  renderField("upload", { relationTo: "pics" }, P1, { readOnly: true, links: links() });
  expect(screen.getByRole("link", { name: "cat.png" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Choose from library" })).toBeNull();
});

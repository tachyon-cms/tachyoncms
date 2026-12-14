// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, within } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeAll, expect, test, vi } from "vitest";
import type { Schema, SchemaEntry } from "#lib/session.svelte.ts";
import { createDraft, type Draft } from "../draft.svelte.ts";
import roundtrip from "../fixtures/roundtrip.json";
import SettingsTab from "./SettingsTab.svelte";

vi.mock("../changes.ts", async (real) => ({
  ...(await real<object>()),
  uploadLimits: () =>
    Promise.resolve({
      storages: [
        { name: "default", local: true },
        { name: "s3", local: false },
      ],
      maxFileSize: 50 * 1024 * 1024,
      maxPixels: 100_000_000,
    }),
}));

beforeAll(() => {
  // jsdom has no modal dialogs.
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
    this.open = true;
  };
  HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
    this.open = false;
  };
});
afterEach(cleanup);

const entryOf = (schema: Schema): SchemaEntry => ({ id: schema.slug, schemaVersion: 3, schema, builtin: false, dataOnly: [] });
async function open(schema: Schema, world: Schema[] = []): Promise<Draft> {
  const entries = [schema, ...world.filter((w) => w.slug !== schema.slug)].map(entryOf);
  const draft = createDraft(entries[0]);
  render(SettingsTab, { draft, world: entries });
  // The server's limits arrive.
  await new Promise((r) => setTimeout(r));
  await tick();
  return draft;
}
const media = (upload: unknown = true): Schema => ({ slug: "media", kind: "collection", upload, fields: [{ name: "alt", type: "text" }] }) as Schema;
const files = () => within(screen.getByRole("group", { name: "Files" }));
const upload = (d: Draft) => d.compact().upload as Record<string, unknown>;

test("turning files on asks first, and writes upload", async () => {
  const draft = await open({ slug: "media", kind: "collection", fields: [] } as Schema);
  await fireEvent.click(files().getByRole("checkbox", { name: "Hold files" }));
  expect(draft.compact().upload).toBeUndefined();
  const ask = screen.getByRole("dialog", { name: "Hold files?" });
  expect(ask.textContent).toContain("Each media gets a file upload, and the media library shows it.");
  await fireEvent.click(within(ask).getByRole("button", { name: "Hold files" }));
  expect(draft.compact().upload).toBe(true);
  expect(files().getByRole("checkbox", { name: "Hold files" })).toHaveProperty("checked", true);
});

test("storage offers only S13's names", async () => {
  const draft = await open(media());
  const storage = files().getByRole("combobox", { name: "Storage" });
  expect(within(storage).getAllByRole("option").map((o) => o.textContent)).toEqual(["default", "s3"]);
  // A local storage keeps files locally: that can't be switched off.
  expect(files().getByRole("checkbox", { name: "Store files in local storage" })).toHaveProperty("disabled", true);
  await fireEvent.change(storage, { target: { value: "s3" } });
  expect(upload(draft).storage).toBe("s3");
  const local = files().getByRole("checkbox", { name: "Store files in local storage" });
  expect(local).toHaveProperty("disabled", false);
  await fireEvent.click(local);
  expect(upload(draft).disableLocalStorage).toBe(true);
});

test("largest file can't pass the server's limit", async () => {
  const draft = await open(media());
  const largest = files().getByRole("textbox", { name: "Largest file (MB)" });
  await fireEvent.input(largest, { target: { value: "60" } });
  expect(draft.compact().upload).toBe(true);
  expect(files().getByText("Up to 50 MB, this server's limit")).toBeTruthy();
  await fireEvent.input(largest, { target: { value: "10" } });
  expect(upload(draft).filesizeLimit).toBe(10 * 1024 * 1024);
  expect(files().queryByText("Up to 50 MB, this server's limit")).toBeNull();
  // Empty again: the server's limit, and the draft as it was.
  await fireEvent.input(largest, { target: { value: "" } });
  expect(draft.compact().upload).toBe(true);
  expect(draft.dirty).toBe(false);
  // The decode limit too.
  const decode = files().getByRole("textbox", { name: "Decode limit (pixels)" });
  await fireEvent.input(decode, { target: { value: "200000000" } });
  expect(draft.compact().upload).toBe(true);
  expect(files().getByText("Up to 100000000 pixels, this server's limit")).toBeTruthy();
  await fireEvent.input(decode, { target: { value: "5000" } });
  expect(upload(draft).constructorOptions).toEqual({ limitInputPixels: 5000 });
});

test("the three guard options are read-only when set and absent otherwise", async () => {
  await open(media({ skipSafeFetch: false, allowRestrictedFileTypes: false, modifyResponseHeaders: {} }));
  expect(files().queryByText(/schema file/)).toBeNull();
  cleanup();
  const draft = await open(media({ skipSafeFetch: true, allowRestrictedFileTypes: true, modifyResponseHeaders: { "X-Frame-Options": "DENY" } }));
  const line = files().getByText(/schema file/);
  expect(line.textContent).toContain("skipSafeFetch");
  expect(line.textContent).toContain("allowRestrictedFileTypes");
  expect(line.textContent).toContain("modifyResponseHeaders");
  // Never a control.
  for (const name of [/skip/i, /restricted/i, /header/i]) expect(files().queryByRole("checkbox", { name })).toBeNull();
  expect(files().queryAllByRole("textbox", { name: /header/i })).toEqual([]);
  expect(draft.dirty).toBe(false);
});

test("turning files off names the upload fields that point here", async () => {
  const pages = { slug: "pages", kind: "collection", labels: { plural: "Pages", singular: "Page" }, fields: [{ name: "hero", type: "upload", relationTo: "media" }] } as Schema;
  const draft = await open(media(), [pages]);
  const hold = files().getByRole("checkbox", { name: "Hold files" });
  await fireEvent.click(hold);
  expect(draft.compact().upload).toBe(true);
  expect(hold).toHaveProperty("checked", true);
  const link = files().getByRole("link", { name: "Pages › Hero" });
  expect(link.getAttribute("href")).toContain("pages");
  // With nothing pointing here, it goes.
  cleanup();
  const alone = await open(media());
  await fireEvent.click(files().getByRole("checkbox", { name: "Hold files" }));
  expect(alone.compact().upload).toBeUndefined();
});

test("each option writes its key and putting it back leaves the draft clean", async () => {
  const draft = await open(media(), roundtrip as unknown as Schema[]);
  const flip = async (name: string, key: string, on: unknown) => {
    await fireEvent.click(files().getByRole("checkbox", { name }));
    expect(upload(draft)[key], key).toEqual(on);
    await fireEvent.click(files().getByRole("checkbox", { name }));
    expect(draft.dirty, key).toBe(false);
  };
  await flip("Images", "mimeTypes", ["image/*"]);
  await flip("Let writers crop images", "crop", false);
  await flip("Let writers set a focal point", "focalPoint", false);
  await flip("Trim plain borders", "trimOptions", {});
  await flip("Keep image metadata", "withMetadata", true);
  await flip("Writers must add a file when creating", "filesRequiredOnCreate", false);
  await flip("Bulk upload", "bulkUpload", true);
  await flip("Show a preview", "displayPreview", true);
  await flip("Hide the file input on create", "hideFileInputOnCreate", true);
  await flip("Hide “Replace file”", "hideRemoveFile", true);
  await flip("Cache tags", "cacheTags", true);
  await flip("Alt", "filenameCompoundIndex", ["alt"]);

  const set = async (name: string, value: string, key: string, want: unknown) => {
    await fireEvent.input(files().getByRole("textbox", { name }), { target: { value } });
    expect(upload(draft)[key], key).toEqual(want);
    await fireEvent.input(files().getByRole("textbox", { name }), { target: { value: "" } });
    expect(draft.dirty, key).toBe(false);
  };
  await set("Other types", "text/csv, text/plain", "mimeTypes", ["text/csv", "text/plain"]);
  await set("Folder in storage", "uploads/media", "staticDir", "uploads/media");
  const resize = within(files().getByRole("group", { name: "Resize the original" }));
  await fireEvent.input(resize.getByRole("textbox", { name: "Width" }), { target: { value: "2000" } });
  expect(upload(draft).resizeOptions).toEqual({ width: 2000 });
  await fireEvent.input(resize.getByRole("textbox", { name: "Width" }), { target: { value: "" } });
  expect(draft.dirty).toBe(false);

  const pick = (name: string, value: string) => fireEvent.change(files().getByRole("combobox", { name }), { target: { value } });
  await pick("Output format", "webp");
  expect(upload(draft).formatOptions).toEqual({ format: "webp" });
  await fireEvent.input(files().getByRole("textbox", { name: "Quality" }), { target: { value: "70" } });
  expect(upload(draft).formatOptions).toEqual({ format: "webp", options: { quality: 70 } });
  await pick("Output format", "");
  expect(draft.dirty).toBe(false);

  await pick("Add from a URL", "list");
  await fireEvent.input(files().getByRole("textbox", { name: "Hosts" }), { target: { value: "example.com, cdn.example.com" } });
  expect(upload(draft).pasteURL).toEqual({ allowList: [{ hostname: "example.com" }, { hostname: "cdn.example.com" }] });
  await pick("Add from a URL", "off");
  expect(upload(draft).pasteURL).toBe(false);
  await pick("Add from a URL", "on");
  expect(draft.dirty).toBe(false);

  // Image sizes: added, named, picked as the thumbnail, removed.
  await fireEvent.click(files().getByRole("button", { name: "Add image size" }));
  const size = within(files().getByRole("group", { name: "Size 1" }));
  expect(size.getByRole("textbox", { name: "Name" })).toBe(document.activeElement);
  await fireEvent.input(size.getByRole("textbox", { name: "Name" }), { target: { value: "thumb" } });
  await fireEvent.input(size.getByRole("textbox", { name: "Width" }), { target: { value: "320" } });
  await fireEvent.change(size.getByRole("combobox", { name: "Fit" }), { target: { value: "contain" } });
  await fireEvent.click(size.getByRole("checkbox", { name: "Don't enlarge" }));
  expect(upload(draft).imageSizes).toEqual([{ name: "thumb", width: 320, fit: "contain", withoutEnlargement: true }]);
  await pick("Thumbnail size", "thumb");
  expect(upload(draft).adminThumbnail).toBe("thumb");
  await pick("Thumbnail size", "");
  await fireEvent.click(files().getByRole("button", { name: "Remove size 1" }));
  expect(draft.dirty).toBe(false);
});

test("a full stored upload mounts clean and edits in place", async () => {
  const world = roundtrip as unknown as Schema[];
  const stored = world.find((s) => s.slug === "media")!;
  const draft = await open(stored, world);
  expect(draft.dirty).toBe(false);
  expect(files().getByRole("textbox", { name: "Largest file (MB)" })).toHaveProperty("value", "10");
  await fireEvent.click(files().getByRole("checkbox", { name: "Bulk upload" }));
  await fireEvent.click(files().getByRole("checkbox", { name: "Bulk upload" }));
  expect(draft.dirty).toBe(false);
});

import { afterEach, beforeEach, expect, test } from "vitest";
import { ApiError, networkError } from "#lib/api/errors.ts";
import { type Access, session, type Schema } from "#lib/session.svelte.ts";
import { searchFields } from "#lib/list/query.ts";
import { askedFields, checkFile, fileSize, nested, processing, refusal } from "./upload.ts";

const file = (name: string, type: string, size: number) => ({ name, type, size });

test("checkFile honours image/* and the size limit", () => {
  const u = { mimeTypes: ["image/*", "application/pdf"], filesizeLimit: 1000 };
  expect(checkFile(file("a.png", "image/png", 10), u)).toBeNull();
  expect(checkFile(file("a.PDF", "application/pdf", 10), u)).toBeNull();
  // Parameters and case don't change the type, as the server reads it.
  expect(checkFile(file("a.svg", "Image/SVG+XML; charset=utf-8", 10), u)).toBeNull();
  expect(checkFile(file("notes.txt", "text/plain", 10), u)).toBe("notes.txt is text/plain; this collection takes image/*, application/pdf.");
  expect(checkFile(file("big.png", "image/png", 1001), u)).toBe("big.png is 1,001 bytes; files here can be up to 1,000 bytes.");
  expect(checkFile(file("edge.png", "image/png", 1000), u)).toBeNull();
  // A type the browser couldn't name is left to the server, which reads the bytes.
  expect(checkFile(file("raw", "", 10), u)).toBeNull();
  // No types and no limit: anything goes (the instance's own limit is the server's to apply).
  expect(checkFile(file("x.bin", "application/octet-stream", 1e12), {})).toBeNull();
  expect(checkFile(file("x.bin", "application/octet-stream", 10), { mimeTypes: ["*/*"] })).toBeNull();
  expect(checkFile(file("x.png", "image/png", 10), { mimeTypes: ["image/png"] })).toBeNull();
  expect(checkFile(file("x.jpg", "image/jpeg", 10), { mimeTypes: ["image/png"] })).not.toBeNull();
});

test("sizes read as people say them", () => {
  expect(fileSize(999)).toBe("999 bytes");
  expect(fileSize(1500)).toBe("1,500 bytes");
  expect(fileSize(15_500)).toBe("15.5 KB");
  expect(fileSize(20_000_000)).toBe("20 MB");
});

const schema = (fields: Schema["fields"], extra: Partial<Schema> = {}): Schema => ({ slug: "pics", fields, upload: {}, ...extra });

beforeEach(() => {
  session.access = {
    collections: {
      pics: {
        create: true,
        fields: { alt: { create: true }, caption: { create: true }, credit: { create: true }, secret: { create: false } },
      },
    },
    globals: {},
    schemas: false,
    users: false,
  } as unknown as Access;
});
afterEach(() => {
  session.access = null;
});

test("asks only for required fields without a default that the caller can set, inside named groups too", () => {
  session.access!.collections.pics.fields = {
    ...session.access!.collections.pics.fields,
    meta: { create: true },
    "meta.source": { create: true },
    "meta.note": { create: true },
    "meta.hidden": { create: false },
    tags: { create: true },
  };
  const s = schema([
    { name: "alt", type: "text", required: true },
    { name: "caption", type: "text" },
    { name: "credit", type: "text", required: true, default: "Staff" },
    { name: "secret", type: "text", required: true },
    { type: "row", fields: [{ name: "owner", type: "relationship", relationTo: "users", required: true, default: "$user.id" }] },
    {
      name: "meta",
      type: "group",
      fields: [
        { name: "source", type: "text", required: true },
        { name: "note", type: "text" },
        { name: "hidden", type: "text", required: true },
      ],
    },
    // A list's rows are added on the edit screen, not asked for here.
    { name: "tags", type: "array", required: true, fields: [{ name: "tag", type: "text", required: true }] },
  ]);
  expect(askedFields(s).map((a) => a.path)).toEqual(["alt", "meta.source"]);
});

test("asked values nest by their paths", () => {
  expect(nested({ alt: "A cat", "meta.source": "Me", "meta.year": 2026 })).toEqual({ alt: "A cat", meta: { source: "Me", year: 2026 } });
});

test("search looks in the filename and the list's searchable fields", () => {
  expect(searchFields(schema([{ name: "alt", type: "text" }]))).toEqual(["filename"]);
  expect(searchFields(schema([], { admin: { listSearchableFields: ["alt", "filename"] } }))).toEqual(["filename", "alt"]);
});

test("an image is processing until its thumbnail size is made", () => {
  const u = { imageSizes: [{ name: "thumbnail" }], adminThumbnail: "thumbnail" };
  expect(processing({ mimeType: "image/png", sizes: { thumbnail: null } }, u)).toBe(true);
  expect(processing({ mimeType: "image/png", sizes: { thumbnail: { url: "/t.png" } } }, u)).toBe(false);
  // Skipped (the image is smaller than the size): written, with nothing in it.
  expect(processing({ mimeType: "image/png", sizes: { thumbnail: { url: null, filename: null } } }, u)).toBe(false);
  // Sizes the caller can't read say nothing either way.
  expect(processing({ mimeType: "image/png" }, u)).toBe(false);
  // Sizes are never made from these, so they never wait.
  expect(processing({ mimeType: "image/svg+xml", sizes: { thumbnail: null } }, u)).toBe(false);
  expect(processing({ mimeType: "application/pdf", sizes: { thumbnail: null } }, u)).toBe(false);
  expect(processing({ mimeType: "image/png", sizes: {} }, {})).toBe(false);
  // Without an admin thumbnail, the first size stands for them all.
  expect(processing({ mimeType: "image/jpeg", sizes: { card: null } }, { imageSizes: [{ name: "card" }] })).toBe(true);
});

test("a refusal gives the server's reason", () => {
  expect(refusal(new ApiError({ status: 413, title: "Content too large", detail: "the file is over this collection's limit of 10 bytes" }))).toBe(
    "the file is over this collection's limit of 10 bytes",
  );
  expect(
    refusal(new ApiError({ status: 422, title: "Validation failed", errors: [{ path: "file.url", message: "this URL points at a private address" }] })),
  ).toBe("this URL points at a private address");
  expect(refusal(networkError())).toBe("The server didn't answer. Check your connection, then try again.");
  expect(refusal(new DOMException("x", "AbortError"))).toBe("Cancelled.");
});

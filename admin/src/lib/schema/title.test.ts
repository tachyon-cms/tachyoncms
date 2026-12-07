import { expect, test } from "vitest";
import type { Schema } from "#lib/session.svelte.ts";
import { titleField, titleOf } from "./title.ts";

const schema = (fields: Schema["fields"], admin?: Schema["admin"]): Schema => ({ slug: "posts", fields, admin });
const id = "0193a5b2-7c1d-7000-8000-000000000001";

test("useAsTitle comes first", () =>
  expect(titleField(schema([{ name: "title", type: "text" }, { name: "headline", type: "text" }], { useAsTitle: "headline" }))).toBe(
    "headline",
  ));

test("then a top-level title or name text field, inside rows and unnamed tabs too", () => {
  expect(titleField(schema([{ name: "name", type: "text" }, { name: "title", type: "text" }]))).toBe("title");
  expect(titleField(schema([{ type: "row", fields: [{ name: "name", type: "text" }] }]))).toBe("name");
  expect(titleField(schema([{ type: "tabs", tabs: [{ label: "A", fields: [{ name: "title", type: "text" }] }] }]))).toBe("title");
  // A named tab nests its fields, so they aren't top-level.
  expect(titleField(schema([{ type: "tabs", tabs: [{ name: "seo", fields: [{ name: "title", type: "text" }] }] }]))).toBeNull();
  expect(titleField(schema([{ name: "title", type: "textarea" }]))).toBeNull();
});

test("then the slug field", () =>
  expect(titleField(schema([{ name: "body", type: "richText" }, { name: "path", type: "slug" }]))).toBe("path"));

test("titleOf falls back to Untitled + short id", () => {
  const s = schema([{ name: "title", type: "text" }]);
  expect(titleOf(s, { id, title: "Hello world" })).toBe("Hello world");
  expect(titleOf(s, { id, title: "  " })).toBe("Untitled 0193a5b2");
  expect(titleOf(schema([]), { id })).toBe("Untitled 0193a5b2");
});

test("titleOf shows a number title as text", () =>
  expect(titleOf(schema([{ name: "n", type: "number" }], { useAsTitle: "n" }), { id, n: 42 })).toBe("42"));

test("a file with no title goes by its filename", () => {
  const files: Schema = { slug: "media", fields: [{ name: "alt", type: "text" }], upload: {} };
  expect(titleOf(files, { id, filename: "cat.png" })).toBe("cat.png");
  expect(titleOf(files, { id })).toBe("Untitled 0193a5b2");
  // A collection that takes no files keeps its Untitled, whatever its fields are called.
  expect(titleOf(schema([]), { id, filename: "cat.png" })).toBe("Untitled 0193a5b2");
});

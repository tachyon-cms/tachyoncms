// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session, type SchemaEntry } from "#lib/session.svelte.ts";
import ReadOnlyDoc from "./ReadOnlyDoc.svelte";

const entry: SchemaEntry = {
  id: "posts",
  schemaVersion: 1,
  builtin: false,
  dataOnly: [],
  schema: {
    slug: "posts",
    labels: { singular: "Post", plural: "Posts" },
    admin: { useAsTitle: "title" },
    fields: [
      { name: "title", type: "text" },
      { name: "body", type: "textarea" },
      { name: "kind", type: "select", options: ["news", "offer"] },
      { name: "seo", type: "group", fields: [{ name: "metaTitle", type: "text" }] },
      { name: "items", type: "array", fields: [{ name: "label", type: "text" }] },
      { name: "featured", type: "checkbox", admin: { position: "sidebar" } },
      { name: "secret", type: "text" },
    ],
  },
};
const read = { read: true, create: true, update: true };

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  session.schemas = [entry];
  session.access = {
    collections: {
      posts: {
        read: true,
        update: true,
        fields: { title: read, body: read, kind: read, seo: read, "seo.metaTitle": read, items: read, "items.label": read, featured: read, secret: { read: false }, hiddenNote: { read: false }, related: read, cover: read, layout: read, "layout.said": read },
      } as never,
    },
    globals: {},
    schemas: false,
    users: false,
  };
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  session.access = null;
});

test("ReadOnlyDoc draws every field read only and sends nothing", async () => {
  const data = { id: "a1", title: "Spring sale", body: "Ten percent off.", kind: "offer", seo: { metaTitle: "Sale" }, items: [{ label: "Hats" }], featured: true };
  const { container } = render(ReadOnlyDoc, { entry, data });
  expect(((await screen.findByRole("textbox", { name: "Title" })) as HTMLInputElement).value).toBe("Spring sale");
  expect((screen.getByRole("textbox", { name: "Meta title" }) as HTMLInputElement).value).toBe("Sale");
  expect(screen.getByDisplayValue("Hats")).toBeTruthy();
  // A field the caller may not read isn't drawn, even empty.
  expect(screen.queryByRole("textbox", { name: "Secret" })).toBeNull();
  const controls = [...container.querySelectorAll<HTMLInputElement>("input, textarea, select")];
  expect(controls.length).toBeGreaterThan(4);
  // A checkbox has no readonly attribute: the editors mark it aria-readonly and refuse the change.
  for (const c of controls) expect(c.disabled || c.readOnly || c.getAttribute("aria-readonly") === "true", c.id || c.name).toBe(true);
  // No Add row, no Remove, no Save: nothing here changes the document.
  for (const b of container.querySelectorAll("button")) expect(/add|remove|delete|save/i.test(b.textContent ?? ""), b.textContent ?? "").toBe(false);
  expect(fetch).not.toHaveBeenCalled();
});

test("a field whose read rule depends on the document shows when the server sent it", async () => {
  const withRule: SchemaEntry = { ...entry, schema: { ...entry.schema, fields: [...entry.schema.fields, { name: "notes", type: "text" }, { name: "hiddenNote", type: "text" }] } };
  session.schemas = [withRule];
  // No collection-level answer for either: only what was sent decides.
  render(ReadOnlyDoc, { entry: withRule, data: { id: "a1", title: "Spring sale", notes: "Ask Ann" } });
  expect(((await screen.findByRole("textbox", { name: "Notes" })) as HTMLInputElement).value).toBe("Ask Ann");
  expect(screen.queryByRole("textbox", { name: "Hidden note" })).toBeNull();
});

test("rich text, links, files and blocks are read only too, and send nothing", async () => {
  const pics: SchemaEntry = { id: "pics", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "pics", upload: true, fields: [{ name: "alt", type: "text" }] } };
  const rich: SchemaEntry = {
    ...entry,
    schema: {
      ...entry.schema,
      fields: [
        { name: "title", type: "text" },
        { name: "body", type: "richText" },
        { name: "related", type: "relationship", relationTo: "posts" },
        { name: "cover", type: "upload", relationTo: "pics" },
        { name: "layout", type: "blocks", blocks: [{ slug: "quote", fields: [{ name: "said", type: "text" }] }] },
      ],
    },
  };
  session.schemas = [rich, pics];
  const body = { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "Ten percent off." }] }] };
  // No depth: links come as bare ids (P27).
  const data = { id: "a1", title: "Spring sale", body, related: "b2", cover: "f1", layout: [{ blockType: "quote", said: "Hello" }] };
  const { container } = render(ReadOnlyDoc, { entry: rich, data });
  const text = await screen.findByRole("textbox", { name: "Body" });
  await vi.waitFor(() => expect(text.getAttribute("contenteditable")).toBe("false"));
  expect(text.getAttribute("aria-readonly")).toBe("true");
  expect(screen.getByDisplayValue("Hello")).toHaveProperty("readOnly", true);
  // No picker, no library, no Add block: nothing that would ask the server or change the list.
  expect(screen.queryByRole("combobox")).toBeNull();
  expect(screen.queryByRole("button", { name: "Choose from library" })).toBeNull();
  for (const b of container.querySelectorAll("button")) expect(/add|remove|delete|upload|choose|move/i.test(b.textContent ?? ""), b.textContent ?? "").toBe(false);
  // Shown by id (P27), in a field nothing can be typed into.
  const related = screen.getByRole("group", { name: "Related" });
  expect(related.querySelector("li")?.textContent?.trim()).toBe("b2");
  expect(container.textContent).not.toContain("(no access)");
  expect(fetch).not.toHaveBeenCalled();
});

test("a profile it didn't title reads as \"A user\", as on the edit screen", async () => {
  const withAuthor: SchemaEntry = { ...entry, schema: { ...entry.schema, fields: [{ name: "title", type: "text" }, { name: "author", type: "relationship", relationTo: "users" }] } };
  session.schemas = [withAuthor];
  session.access!.collections.posts = { read: true, fields: { title: read, author: read } } as never;
  render(ReadOnlyDoc, { entry: withAuthor, data: { id: "a1", title: "Spring sale", author: "3f0c9a1e-0000-4000-8000-000000000001" } });
  expect(((await screen.findByRole("textbox", { name: "Author" })) as HTMLInputElement).value).toBe("A user");
});

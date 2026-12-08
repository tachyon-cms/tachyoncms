import { beforeEach, expect, test } from "vitest";
import dataFieldsFixtures from "#lib/schema/fixtures/data-fields.json";
import { type Field, type Schema, type SchemaEntry, session } from "#lib/session.svelte.ts";
import defaultsFixtures from "./fixtures/defaults.json";
import { createForm } from "./form.svelte.ts";

const A = "0193a5b2-7c1d-7000-8000-00000000000a";
const B = "0193a5b2-7c1d-7000-8000-00000000000b";
const M = "0193a5b2-7c1d-7000-8000-00000000000c";
const U = "0193a5b2-7c1d-7000-8000-00000000000d";

const entry = (schema: Schema, dataOnly: Field[] = []): SchemaEntry => ({ id: schema.slug, schemaVersion: 1, schema, builtin: false, dataOnly });

beforeEach(() => {
  session.schemas = [
    entry({ slug: "posts", fields: [{ name: "title", type: "text" }] }),
    entry({ slug: "authors", fields: [{ name: "name", type: "text" }] }),
    entry({ slug: "cta", kind: "block", fields: [{ name: "target", type: "relationship", relationTo: "posts" }] }),
  ];
});

// Every kind of field, laid out every way, as one schema.
const fields: Field[] = [
  { name: "title", type: "text", required: true, default: "Untitled" },
  { name: "summary", type: "textarea" },
  { name: "views", type: "number", default: 0 },
  { name: "scores", type: "number", hasMany: true },
  { name: "tags", type: "text", hasMany: true, default: ["news"] },
  { name: "contact", type: "email" },
  { name: "site", type: "url" },
  { name: "slug", type: "slug" },
  { name: "when", type: "date" },
  { name: "kind", type: "select", options: ["a", "b"], default: "a" },
  { name: "many", type: "select", options: ["a", "b"], multiple: true },
  { name: "pick", type: "radio", options: ["x", "y"] },
  { name: "done", type: "boolean", default: false },
  { name: "data", type: "json", default: { b: 1, a: [1, { d: 2, c: 3 }] } },
  { name: "snippet", type: "code" },
  { name: "where", type: "point" },
  { name: "author", type: "relationship", relationTo: "users", default: "$user.id", access: { create: ["admin"], update: ["admin"] } },
  { name: "writer", type: "relationship", relationTo: "authors" },
  { name: "related", type: "relationship", relationTo: ["posts", "authors"], hasMany: true },
  { name: "image", type: "upload", relationTo: "media" },
  { type: "row", fields: [{ name: "left", type: "text" }] },
  { type: "collapsible", label: "More", fields: [{ name: "inside", type: "text" }] },
  { name: "seo", type: "group", fields: [{ name: "noindex", type: "boolean", default: false }, { name: "title", type: "text" }] },
  {
    type: "tabs",
    tabs: [
      { name: "meta", label: "Meta", fields: [{ name: "see", type: "relationship", relationTo: "posts", hasMany: true }] },
      { label: "Plain", fields: [{ name: "plain", type: "text" }] },
    ],
  },
  { name: "items", type: "array", fields: [{ name: "label", type: "text", default: "x" }, { name: "doc", type: "relationship", relationTo: "posts" }] },
  { name: "layout", type: "blocks", blocks: [{ slug: "hero", fields: [{ name: "heading", type: "text" }] }, { blockRef: "cta" }] },
  { name: "body", type: "richText", relationTo: ["posts"] },
  { name: "posts", type: "join", collection: "posts", on: "writer" },
  { name: "writerName", type: "text", virtual: "writer.name" },
];
const dataOnly: Field[] = [
  { name: "url", type: "text", builtin: true, computed: true },
  { name: "filename", type: "text", builtin: true, admin: { readOnly: true } },
  { name: "folder", type: "relationship", relationTo: "folders", builtin: true },
];
const posts = entry({ slug: "posts", fields }, dataOnly);

const read = {
  id: A,
  createdAt: "2026-12-01T00:00:00.000Z",
  updatedAt: "2026-12-05T00:00:00.000Z",
  _status: "draft",
  title: "Hi",
  views: 3,
  scores: [1, 2],
  tags: ["a"],
  contact: "a@b.co",
  site: "https://example.com",
  slug: "hi",
  when: "2026-12-05T09:30:00.000Z",
  kind: "b",
  many: ["a"],
  pick: "x",
  done: true,
  data: { z: 1, a: { y: [1, 2], x: null } },
  snippet: "x = 1",
  where: [-0.1, 51.5],
  author: { id: U, name: "Ann", email: "ann@example.com" },
  writer: { id: B, name: "Bob" },
  related: [
    { relationTo: "posts", value: { id: A, title: "Hi" } },
    { relationTo: "authors", value: B },
  ],
  image: { id: M, filename: "a.jpg", thumbnailURL: "/t.jpg" },
  left: "l",
  seo: { title: "T" },
  meta: { see: [{ id: A, title: "Hi" }] },
  plain: "p",
  items: [{ label: "one", doc: { id: A, title: "Hi" } }],
  layout: [
    { id: "b1", blockType: "hero", heading: "H" },
    { id: "b2", blockType: "cta", target: { id: A, title: "Hi" } },
  ],
  body: {
    type: "doc",
    content: [
      { type: "paragraph", content: [{ type: "text", text: "x", marks: [{ type: "link", attrs: { doc: { relationTo: "posts", value: { id: A, title: "Hi" } } } }] }] },
      { type: "relationship", attrs: { relationTo: "posts", value: { id: A, title: "Hi" } } },
    ],
  },
  posts: { docs: [{ id: A, title: "Hi" }], hasNextPage: false },
  writerName: "Bob",
  url: "/api/posts/file/a.jpg",
  filename: "a.jpg",
  folder: { id: M, name: "Photos" },
};

test("opening is never dirty, for every kind", () => {
  const form = createForm(posts, structuredClone(read), "edit", () => session.schemas);
  expect(form.dirty).toBe(false);
  expect(form.patch()).toStrictEqual({});
  expect(form.updatedAt).toBe(read.updatedAt);
  // Links were turned into ids, and remembered for display.
  expect(form.values.writer).toBe(B);
  expect(form.values.folder).toBe(M);
  expect(form.links.get(`authors:${B}`)).toStrictEqual({ title: "Bob" });
});

test("a new document is never dirty, for every schema the fixtures hold", () => {
  for (const f of [...dataFieldsFixtures, ...defaultsFixtures, { fields }])
    expect(createForm(entry({ slug: "x", fields: f.fields as Field[] }), null, "create", () => session.schemas).dirty).toBe(false);
});

test("a change makes it dirty, and undoing it makes it clean", () => {
  const form = createForm(posts, structuredClone(read), "edit", () => session.schemas);
  form.values.title = "Changed";
  expect(form.dirty).toBe(true);
  expect(form.patch()).toStrictEqual({ title: "Changed" });
  form.values.title = "Hi";
  expect(form.dirty).toBe(false);
  (form.values.seo as Record<string, unknown>).title = "U";
  expect(form.patch()).toStrictEqual({ seo: { title: "U" } });
});

test("a create body holds no $user.id, seeded or literal", () => {
  const form = createForm(posts, null, "create", () => session.schemas);
  expect(form.updatedAt).toBeNull();
  expect("author" in form.values).toBe(false);
  expect(form.values.title).toBe("Untitled");
  form.values.summary = "S";
  const body = form.patch();
  expect(body).toStrictEqual({ summary: "S" });
  expect(JSON.stringify(body)).not.toContain("$user.id");
});

test("fields the caller may not write are left out", () => {
  const access = { title: { create: true, update: false }, summary: { create: true, update: true } };
  const form = createForm(posts, structuredClone(read), "edit", () => session.schemas, access);
  form.values.title = "No";
  form.values.summary = "Yes";
  expect(form.patch()).toStrictEqual({ summary: "Yes" });
  const created = createForm(posts, null, "create", () => session.schemas, access);
  created.values.title = "Yes";
  created.values.slug = "no";
  expect(created.patch()).toStrictEqual({ title: "Yes" });
});

const later = "2026-12-05T01:00:00.000Z";

test("markSaved takes the answer as the new baseline and updatedAt", async () => {
  const form = createForm(posts, structuredClone(read), "edit", () => session.schemas);
  form.values.title = "Saved";
  const sent = form.beginSave();
  await form.markSaved({ ...structuredClone(read), title: "Saved", updatedAt: later }, sent);
  expect(form.dirty).toBe(false);
  expect(form.updatedAt).toBe(later);
  expect(form.baseline.title).toBe("Saved");
  expect(form.values.writer).toBe(B);
});

test("what's typed while a save is in flight survives it and is sent next", async () => {
  const form = createForm(posts, structuredClone(read), "edit", () => session.schemas);
  form.values.title = "Saved";
  const sent = form.beginSave();
  form.values.summary = "Typed meanwhile";
  await form.markSaved({ ...structuredClone(read), title: "Saved", updatedAt: later }, sent);
  expect(form.values.summary).toBe("Typed meanwhile");
  expect(form.values.title).toBe("Saved");
  expect(form.dirty).toBe(true);
  expect(form.patch()).toStrictEqual({ summary: "Typed meanwhile" });
});

test("a value the server changed in its answer replaces what was sent", async () => {
  const form = createForm(posts, structuredClone(read), "edit", () => session.schemas);
  form.values.title = "  Saved  ";
  const sent = form.beginSave();
  await form.markSaved({ ...structuredClone(read), title: "Saved", updatedAt: later }, sent);
  expect(form.values.title).toBe("Saved");
  expect(form.dirty).toBe(false);
});

test("a group leaf typed during a save keeps the leaf the server set beside it", async () => {
  const form = createForm(posts, structuredClone(read), "edit", () => session.schemas);
  form.values.seo = { noindex: true, title: null };
  const sent = form.beginSave();
  (form.values.seo as Record<string, unknown>).noindex = false;
  await form.markSaved({ ...structuredClone(read), seo: { noindex: true, title: "Set by a hook" }, updatedAt: later }, sent);
  expect(form.values.seo).toStrictEqual({ noindex: false, title: "Set by a hook" });
  expect(form.patch()).toStrictEqual({ seo: { noindex: false } });
});

test("rows saved without an id keep the id the answer gave them when the list changes during the save", async () => {
  const form = createForm(posts, structuredClone(read), "edit", () => session.schemas);
  form.values.layout = [{ blockType: "hero", heading: "New" }];
  const sent = form.beginSave();
  (form.values.layout as Record<string, unknown>[])[0].heading = "Newer";
  await form.markSaved({ ...structuredClone(read), layout: [{ id: "r1", blockType: "hero", heading: "New" }], updatedAt: later }, sent);
  expect(form.values.layout).toStrictEqual([{ id: "r1", blockType: "hero", heading: "Newer" }]);
  expect(form.patch()).toStrictEqual({ layout: [{ id: "r1", blockType: "hero", heading: "Newer" }] });
});

test("rows inside rows keep the ids the answer gave them, in kept rows and in new ones", async () => {
  const cells = { name: "cells", type: "blocks", blocks: [{ slug: "cell", fields: [{ name: "text", type: "text" }] }] };
  const items = { name: "items", type: "array", fields: [{ name: "label", type: "text" }] };
  const pages = entry({ slug: "pages", fields: [{ name: "layout", type: "blocks", blocks: [{ slug: "section", fields: [cells, { name: "box", type: "group", fields: [items] }] }] }] });
  const form = createForm(pages, { id: A, updatedAt: "2026-12-05T00:00:00.000Z", layout: [{ id: "s1", blockType: "section", cells: [], box: { items: [] } }] }, "edit", () => session.schemas);
  type Row = Record<string, unknown>;
  const layout = () => form.values.layout as Row[];
  layout()[0].cells = [{ blockType: "cell", text: "a" }];
  (layout()[0].box as Row).items = [{ id: null, label: "x" }];
  layout().push({ blockType: "section", cells: [{ blockType: "cell", text: "b" }], box: { items: [] } });
  const sent = form.beginSave();
  ((layout()[0].cells as Row[])[0]).text = "a2";
  ((layout()[1].cells as Row[])[0]).text = "b2";
  await form.markSaved(
    {
      id: A,
      updatedAt: later,
      layout: [
        { id: "s1", blockType: "section", cells: [{ id: "c1", blockType: "cell", text: "a" }], box: { items: [{ id: "i1", label: "x" }] } },
        { id: "s2", blockType: "section", cells: [{ id: "c2", blockType: "cell", text: "b" }], box: { items: [] } },
      ],
    },
    sent,
  );
  expect(form.values.layout).toStrictEqual([
    { id: "s1", blockType: "section", cells: [{ id: "c1", blockType: "cell", text: "a2" }], box: { items: [{ id: "i1", label: "x" }] } },
    { id: "s2", blockType: "section", cells: [{ id: "c2", blockType: "cell", text: "b2" }], box: { items: [] } },
  ]);
});

test("an answer to an older save than the latest is ignored", async () => {
  const form = createForm(posts, structuredClone(read), "edit", () => session.schemas);
  form.values.title = "First";
  const first = form.beginSave();
  form.values.title = "Second";
  const second = form.beginSave();
  await form.markSaved({ ...structuredClone(read), title: "Second", updatedAt: later }, second);
  await form.markSaved({ ...structuredClone(read), title: "First", updatedAt: "2026-12-05T00:30:00.000Z" }, first);
  expect(form.updatedAt).toBe(later);
  expect(form.values.title).toBe("Second");
  expect(form.dirty).toBe(false);
});

test("an answer of only the id is followed by a read for its updatedAt", async () => {
  const form = createForm(posts, structuredClone(read), "edit", () => session.schemas);
  form.values.title = "Saved";
  const sent = form.beginSave();
  form.values.summary = "Typed meanwhile";
  await form.markSaved({ id: A }, sent, async () => ({ ...structuredClone(read), title: "Saved", updatedAt: later }));
  expect(form.updatedAt).toBe(later);
  expect(form.baseline.title).toBe("Saved");
  expect(form.patch()).toStrictEqual({ summary: "Typed meanwhile" });
});

test("when that read fails, no precondition is sent and nothing typed is lost", async () => {
  for (const refetch of [
    async () => {
      throw new Error("404");
    },
    async () => ({ id: A }),
    undefined,
  ]) {
    const form = createForm(posts, structuredClone(read), "edit", () => session.schemas);
    form.values.title = "Saved";
    const sent = form.beginSave();
    form.values.summary = "Typed meanwhile";
    await form.markSaved({ id: A }, sent, refetch);
    expect(form.updatedAt).toBeNull();
    expect(form.patch()).toStrictEqual({ summary: "Typed meanwhile" });
  }
});

test("differs names the fields stored values changed from the baseline; rebase takes only the time", () => {
  const e = entry({ slug: "posts", fields: [{ name: "title", type: "text" }, { name: "body", type: "textarea" }] });
  const form = createForm(e, { id: A, title: "Hi", body: "x", updatedAt: "2026-12-05T10:00:00.000Z" }, "edit", () => session.schemas);
  form.values.title = "mine";
  expect(form.differs({ id: A, title: "Hi", body: "x", updatedAt: "2026-12-05T10:05:00.000Z" })).toEqual([]);
  expect(form.differs({ id: A, title: "theirs", body: "y", updatedAt: "2026-12-05T10:05:00.000Z" })).toEqual(["title", "body"]);
  form.rebase("2026-12-05T10:05:00.000Z");
  expect([form.updatedAt, form.values.title, form.dirty]).toEqual(["2026-12-05T10:05:00.000Z", "mine", true]);
});

test("differs compares links by id, however populated the refetch is, and never sends a join", () => {
  const e = entry({
    slug: "posts",
    fields: [
      { name: "author", type: "relationship", relationTo: "authors" },
      { name: "about", type: "relationship", relationTo: ["posts", "authors"], hasMany: true },
      { name: "items", type: "array", fields: [{ name: "link", type: "relationship", relationTo: "posts" }] },
      { name: "replies", type: "join", collection: "posts", on: "about" },
    ],
  });
  const read = (title: string) => ({
    id: A,
    author: { id: B, name: title },
    about: [{ relationTo: "posts", value: { id: M, title } }],
    items: [{ link: { id: M, title } }],
    replies: { docs: [{ id: M, title }], hasNextPage: false },
    updatedAt: "2026-12-05T10:00:00.000Z",
  });
  const form = createForm(e, read("first"), "edit", () => session.schemas);
  expect(form.values).toMatchObject({ author: B, about: [{ relationTo: "posts", value: M }], items: [{ link: M }] });
  // Their titles changed, not the links: nothing differs.
  expect(form.differs(read("renamed"))).toEqual([]);
  expect(form.differs({ ...read("x"), author: U, items: [{ link: B }] })).toEqual(["author", "items"]);
  // A join's page read again isn't an edit.
  form.values.replies = { docs: [], hasNextPage: false };
  expect(form.patch()).toEqual({});
});

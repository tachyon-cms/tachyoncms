import { beforeEach, expect, test } from "vitest";
import { type Field, type Schema, session } from "#lib/session.svelte.ts";
import fixtures from "./fixtures/defaults.json";
import { applyDefaults, defaults, type LinkCache, linkToWritable, toWritable } from "./values.ts";

const A = "0193a5b2-7c1d-7000-8000-00000000000a";
const B = "0193a5b2-7c1d-7000-8000-00000000000b";
const M = "0193a5b2-7c1d-7000-8000-00000000000c";

const entry = (schema: Schema) => ({ id: schema.slug, schemaVersion: 1, schema, builtin: false, dataOnly: [] });

beforeEach(() => {
  session.schemas = [
    entry({ slug: "posts", fields: [{ name: "title", type: "text" }] }),
    entry({ slug: "authors", fields: [{ name: "name", type: "text" }] }),
    entry({ slug: "media", fields: [{ name: "alt", type: "text" }] }),
    entry({ slug: "cta", kind: "block", fields: [{ type: "row", fields: [{ name: "target", type: "relationship", relationTo: "posts" }] }] }),
  ];
});

const author: Field = {
  name: "author",
  type: "relationship",
  relationTo: "users",
  default: "$user.id",
  access: { create: ["admin"], update: ["admin"] },
};

test("$user.id is never seeded and never in a create body", () => {
  const seeded = defaults([author, { type: "row", fields: [{ name: "title", type: "text", default: "Hello" }] }], session.schemas);
  expect(seeded).toStrictEqual({ title: "Hello" });
  expect("author" in seeded).toBe(false);
});

test("a literal-string default elsewhere is seeded", () => {
  const literal = "$user.id";
  expect(
    defaults([
      { name: "note", type: "text", default: literal },
      { name: "many", type: "relationship", relationTo: "users", hasMany: true, default: [literal] },
      { name: "poly", type: "relationship", relationTo: ["users"], default: literal },
      { name: "other", type: "relationship", relationTo: "authors", default: literal },
    ], session.schemas),
  ).toStrictEqual({ note: literal, many: [literal], poly: literal, other: literal });
});

test("defaults reach into groups and named tabs, and are copies", () => {
  const tags = ["a"];
  const fields: Field[] = [
    { name: "seo", type: "group", fields: [{ name: "noindex", type: "boolean", default: false }] },
    { type: "tabs", tabs: [{ name: "meta", label: "Meta", fields: [{ name: "tags", type: "text", hasMany: true, default: tags }] }] },
    { name: "empty", type: "group", fields: [{ name: "x", type: "text" }] },
  ];
  const seeded = defaults(fields, session.schemas);
  expect(seeded).toStrictEqual({ seo: { noindex: false }, meta: { tags: ["a"] } });
  expect((seeded.meta as { tags: unknown }).tags).not.toBe(tags);
});

test("a group's own default goes over its fields' defaults, as the server fills them", () =>
  expect(
    defaults([
      {
        name: "seo",
        type: "group",
        default: { title: "Mine" },
        fields: [
          { name: "title", type: "text", default: "Theirs" },
          { name: "noindex", type: "boolean", default: false },
        ],
      },
    ], session.schemas),
  ).toStrictEqual({ seo: { title: "Mine", noindex: false } }));

test.each(fixtures.map((f) => [f.name, f] as const))("defaults as the server fills them: %s", (_, f) =>
  expect(defaults(f.fields as Field[], session.schemas)).toStrictEqual(f.expected));

test("applyDefaults fills only what's missing and leaves its input alone", () => {
  const fields: Field[] = [
    { name: "seo", type: "group", fields: [{ name: "noindex", type: "boolean", default: false }] },
    { name: "items", type: "array", fields: [{ name: "x", type: "text", default: "y" }] },
    { name: "title", type: "text", default: "Hello" },
  ];
  const doc = { seo: {}, items: [{}, { x: null }], title: null };
  const before = structuredClone(doc);
  // A null that's there is a value: only a missing key takes the default.
  expect(applyDefaults(fields, doc, session.schemas)).toStrictEqual({ seo: { noindex: false }, items: [{ x: "y" }, { x: null }], title: null });
  expect(doc).toStrictEqual(before);
});

test("a relationship node with no value gains no value key", () => {
  const body = { type: "doc", content: [{ type: "relationship", attrs: { relationTo: "posts" } }] };
  expect(toWritable([{ name: "body", type: "richText" }], { id: A, body }, new Map(), session.schemas)).toStrictEqual({ id: A, body });
});

test("linkToWritable turns one populated link into an id and remembers it", () => {
  const cache: LinkCache = new Map();
  expect(linkToWritable({ id: A, name: "Ann" }, "authors", cache, session.schemas)).toBe(A);
  expect(cache.get(`authors:${A}`)).toStrictEqual({ title: "Ann" });
  expect(linkToWritable(B, "authors", cache, session.schemas)).toBe(B);
  expect(linkToWritable(null, "authors", cache, session.schemas)).toBeNull();
  expect(linkToWritable({ id: M, filename: "a.jpg", thumbnailURL: "/t.jpg" }, "media", cache, session.schemas)).toBe(M);
  expect(cache.get(`media:${M}`)).toStrictEqual({ title: "a.jpg", thumbnail: "/t.jpg" });
});

test("polymorphic becomes {relationTo, value}", () => {
  const cache: LinkCache = new Map();
  const field: Field = { name: "related", type: "relationship", relationTo: ["posts", "authors"], hasMany: true };
  const doc = {
    id: B,
    related: [
      { relationTo: "posts", value: { id: A, title: "Hi" } },
      { relationTo: "authors", value: B },
    ],
  };
  expect(toWritable([field], doc, cache, session.schemas)).toStrictEqual({
    id: B,
    related: [
      { relationTo: "posts", value: A },
      { relationTo: "authors", value: B },
    ],
  });
  expect(cache.get(`posts:${A}`)).toStrictEqual({ title: "Hi" });
  expect(cache.has(`authors:${B}`)).toBe(false);
});

test("populated links become ids at any depth and fill the cache", () => {
  const fields: Field[] = [
    { name: "title", type: "text" },
    { type: "row", fields: [{ name: "author", type: "relationship", relationTo: "authors" }] },
    { name: "seo", type: "group", fields: [{ name: "image", type: "upload", relationTo: "media" }] },
    {
      type: "tabs",
      tabs: [{ name: "meta", label: "Meta", fields: [{ name: "see", type: "relationship", relationTo: "posts", hasMany: true }] }],
    },
    { name: "links", type: "array", fields: [{ name: "doc", type: "relationship", relationTo: "posts" }] },
    {
      name: "layout",
      type: "blocks",
      blocks: [{ slug: "hero", fields: [{ name: "image", type: "upload", relationTo: "media" }] }, { blockRef: "cta" }],
    },
    {
      name: "body",
      type: "richText",
      relationTo: ["posts", "media"],
      blocks: [{ slug: "quote", fields: [{ name: "by", type: "relationship", relationTo: "authors" }] }],
      upload: { collections: { media: { fields: [{ name: "credit", type: "relationship", relationTo: "authors" }] } } },
    },
  ];
  const post = { id: A, title: "Hi" };
  const ann = { id: B, name: "Ann" };
  const pic = { id: M, filename: "a.jpg" };
  const doc = {
    id: A,
    title: "Hi",
    updatedAt: "2026-12-05T00:00:00Z",
    author: ann,
    seo: { image: pic },
    meta: { see: [post, B] },
    links: [{ id: "r1", doc: post }, { id: "r2", doc: null }],
    layout: [
      { id: "b1", blockType: "hero", image: pic },
      { id: "b2", blockType: "cta", target: post },
      { id: "b3", blockType: "gone", target: post },
    ],
    body: {
      type: "doc",
      content: [
        {
          type: "paragraph",
          content: [
            { type: "text", text: "see", marks: [{ type: "bold" }, { type: "link", attrs: { doc: { relationTo: "posts", value: post }, newTab: true } }] },
          ],
        },
        { type: "relationship", attrs: { relationTo: "posts", value: post } },
        { type: "upload", attrs: { relationTo: "media", value: pic, fields: { credit: ann } } },
        { type: "block", attrs: { blockType: "quote", id: "q1", fields: { by: ann } } },
        { type: "blockquote", content: [{ type: "relationship", attrs: { relationTo: "posts", value: B } }] },
      ],
    },
  };
  const before = structuredClone(doc);
  const cache: LinkCache = new Map();
  expect(toWritable(fields, doc, cache, session.schemas)).toStrictEqual({
    id: A,
    title: "Hi",
    updatedAt: "2026-12-05T00:00:00Z",
    author: B,
    seo: { image: M },
    meta: { see: [A, B] },
    links: [{ id: "r1", doc: A }, { id: "r2", doc: null }],
    layout: [
      { id: "b1", blockType: "hero", image: M },
      { id: "b2", blockType: "cta", target: A },
      // A block type the schema doesn't know is left as read.
      { id: "b3", blockType: "gone", target: post },
    ],
    body: {
      type: "doc",
      content: [
        {
          type: "paragraph",
          content: [
            { type: "text", text: "see", marks: [{ type: "bold" }, { type: "link", attrs: { doc: { relationTo: "posts", value: A }, newTab: true } }] },
          ],
        },
        { type: "relationship", attrs: { relationTo: "posts", value: A } },
        { type: "upload", attrs: { relationTo: "media", value: M, fields: { credit: B } } },
        { type: "block", attrs: { blockType: "quote", id: "q1", fields: { by: B } } },
        { type: "blockquote", content: [{ type: "relationship", attrs: { relationTo: "posts", value: B } }] },
      ],
    },
  });
  expect(doc).toStrictEqual(before);
  expect(Object.fromEntries(cache)).toStrictEqual({
    [`authors:${B}`]: { title: "Ann" },
    [`media:${M}`]: { title: "a.jpg" },
    [`posts:${A}`]: { title: "Hi" },
  });
});

test("data-only fields passed in are walked like any field", () => {
  const cache: LinkCache = new Map();
  const folder: Field = { name: "folder", type: "relationship", relationTo: "folders", builtin: true };
  expect(toWritable([folder], { id: M, folder: { id: A, name: "Photos" } }, cache, session.schemas)).toStrictEqual({ id: M, folder: A });
  // No schema for the target: the id stands in for its title.
  expect(cache.get(`folders:${A}`)).toStrictEqual({ title: A });
});

test("keys like __proto__ in read JSON stay plain data", () => {
  const doc = JSON.parse(`{"id": "${A}", "__proto__": {"polluted": true}, "seo": {"__proto__": {"polluted": true}, "constructor": 1}}`);
  const out = toWritable([{ name: "seo", type: "group", fields: [] }], doc, new Map(), session.schemas);
  expect(Object.getPrototypeOf(out)).toBe(Object.prototype);
  expect(Object.getPrototypeOf(out.seo)).toBe(Object.prototype);
  expect(Object.hasOwn(out, "__proto__")).toBe(true);
  expect(({} as Record<string, unknown>).polluted).toBeUndefined();
});

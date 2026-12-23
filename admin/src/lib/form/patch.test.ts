import { expect, test } from "vitest";
import { type Field, session } from "#lib/session.svelte.ts";
import permalink from "#lib/edit/fixtures/permalink.json";
import { canonicalJson } from "./canonical.ts";
import { buildPatch } from "./patch.ts";

const A = "0193a5b2-7c1d-7000-8000-00000000000a";

test("canonicalJson ignores key order and undefined, not nulls in arrays", () => {
  expect(canonicalJson({ b: 1, a: { d: [2, { y: 1, x: 2 }], c: undefined } })).toBe('{"a":{"d":[2,{"x":2,"y":1}]},"b":1}');
  expect(canonicalJson(undefined)).toBe(canonicalJson(null));
  expect(canonicalJson([1, null])).not.toBe(canonicalJson([1]));
});

test("opening is never dirty; key order is ignored", () => {
  const fields: Field[] = [
    { name: "seo", type: "group", fields: [{ name: "title", type: "text" }, { name: "noindex", type: "boolean" }] },
    { name: "data", type: "json" },
    { name: "title", type: "text" },
  ];
  const baseline = { title: "Hi", seo: { title: "T", noindex: false }, data: { b: 1, a: 2 } };
  const current = { data: { a: 2, b: 1 }, seo: { noindex: false, title: "T" }, title: "Hi", extra: undefined };
  expect(buildPatch(fields, baseline, current, session.schemas)).toStrictEqual({});
  // Absent, undefined and null are all "no value".
  expect(buildPatch([{ name: "note", type: "text" }], {}, { note: undefined }, session.schemas)).toStrictEqual({});
  expect(buildPatch([{ name: "note", type: "text" }], {}, { note: null }, session.schemas)).toStrictEqual({});
});

test("only changed top-level fields are sent", () => {
  const fields: Field[] = [
    { name: "title", type: "text" },
    { type: "row", fields: [{ name: "summary", type: "textarea" }] },
  ];
  expect(buildPatch(fields, { title: "a", summary: "s" }, { title: "b", summary: "s" }, session.schemas)).toStrictEqual({ title: "b" });
  // A key that isn't a field, such as `id` or `updatedAt`, is never sent.
  expect(buildPatch(fields, { id: A, updatedAt: "x" }, { id: "y", updatedAt: "z" }, session.schemas)).toStrictEqual({});
});

test("group sends only changed leaves", () => {
  const fields: Field[] = [
    {
      name: "seo",
      type: "group",
      fields: [
        { name: "title", type: "text" },
        { name: "description", type: "text" },
        { name: "og", type: "group", fields: [{ name: "image", type: "text" }, { name: "alt", type: "text" }] },
      ],
    },
    { type: "tabs", tabs: [{ name: "meta", label: "Meta", fields: [{ name: "a", type: "text" }, { name: "b", type: "text" }] }] },
  ];
  const baseline = { seo: { title: "T", description: "D", og: { image: "i", alt: "a" } }, meta: { a: "1", b: "2" } };
  const current = { seo: { title: "T2", description: "D", og: { image: "i", alt: "b" } }, meta: { a: "1", b: "3" } };
  expect(buildPatch(fields, baseline, current, session.schemas)).toStrictEqual({ seo: { title: "T2", og: { alt: "b" } }, meta: { b: "3" } });
  // A leaf removed is cleared.
  expect(buildPatch(fields, baseline, { ...baseline, seo: { ...baseline.seo, description: undefined } }, session.schemas)).toStrictEqual({
    seo: { description: null },
  });
  // A whole group cleared clears its leaves, never the group, which would wipe leaves the
  // caller can't read.
  expect(buildPatch(fields, baseline, { ...baseline, seo: null }, session.schemas)).toStrictEqual({
    seo: { title: null, description: null, og: { image: null, alt: null } },
  });
  // Only the leaves the caller may write.
  const may = (p: string) => p !== "seo.description";
  expect(buildPatch(fields, baseline, { ...baseline, seo: null }, session.schemas, may)).toStrictEqual({
    seo: { title: null, og: { image: null, alt: null } },
  });
  // A group the document didn't have yet sends what was filled in.
  expect(buildPatch(fields, {}, { seo: { title: "New", og: {} } }, session.schemas)).toStrictEqual({ seo: { title: "New" } });
});

test("arrays, blocks and json go whole; cleared is null", () => {
  const fields: Field[] = [
    { name: "items", type: "array", fields: [{ name: "x", type: "text" }, { name: "y", type: "text" }] },
    { name: "layout", type: "blocks", blocks: [{ slug: "hero", fields: [{ name: "h", type: "text" }] }] },
    { name: "data", type: "json" },
    { name: "body", type: "richText" },
    { name: "title", type: "text" },
    { name: "tags", type: "text", hasMany: true },
  ];
  const baseline = {
    items: [{ x: "1", y: "2" }, { x: "3", y: "4" }],
    layout: [{ id: "b1", blockType: "hero", h: "a" }],
    data: { a: { b: 1, c: 2 } },
    body: { type: "doc", content: [{ type: "paragraph" }] },
    title: "T",
    tags: ["a", "b"],
  };
  const current = {
    items: [{ x: "1", y: "2" }, { x: "3", y: "5" }],
    layout: [{ id: "b1", blockType: "hero", h: "b" }],
    data: { a: { b: 1, c: 3 } },
    body: { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "x" }] }] },
    title: undefined,
    tags: [],
  };
  expect(buildPatch(fields, baseline, current, session.schemas)).toStrictEqual({
    items: current.items,
    layout: current.layout,
    data: current.data,
    body: current.body,
    title: null,
    tags: [],
  });
});

test("new array rows go without id; block rows keep theirs", () => {
  const fields: Field[] = [
    { name: "items", type: "array", fields: [{ name: "x", type: "text" }] },
    { name: "layout", type: "blocks", blocks: [{ slug: "hero", fields: [{ name: "h", type: "text" }] }] },
  ];
  const baseline = { items: [{ x: "1" }], layout: [{ id: "b1", blockType: "hero", h: "a" }] };
  const current = {
    items: [{ x: "1" }, { x: "2" }],
    layout: [{ id: "b1", blockType: "hero", h: "a" }, { blockType: "hero", h: "new" }],
  };
  const patch = buildPatch(fields, baseline, current, session.schemas);
  expect(patch).toStrictEqual(current);
  expect((patch.items as object[]).some((r) => "id" in r)).toBe(false);
  expect((patch.layout as { id?: string }[]).map((r) => r.id)).toStrictEqual(["b1", undefined]);
});

test("computed dataOnly fields are never sent", () => {
  const dataOnly: Field[] = [
    { name: "url", type: "text", builtin: true, computed: true },
    { name: "thumbnailURL", type: "text", builtin: true, computed: true },
    { name: "filename", type: "text", builtin: true, admin: { readOnly: true } },
    { name: "focalX", type: "number", builtin: true },
    { name: "folder", type: "relationship", relationTo: "folders", builtin: true },
  ];
  const fields: Field[] = [
    { name: "alt", type: "text" },
    { name: "posts", type: "join", collection: "posts", on: "image" },
    { name: "authorName", type: "text", virtual: "author.name" },
    ...dataOnly,
  ];
  const baseline = { alt: "a", url: "/u", thumbnailURL: "/t", filename: "a.jpg", focalX: 50, folder: null, posts: { docs: [] }, authorName: "Ann" };
  const current = {
    alt: "b",
    url: "/v",
    thumbnailURL: "/w",
    filename: "b.jpg",
    focalX: 20,
    folder: A,
    posts: { docs: [A], hasNextPage: false },
    authorName: "Bob",
  };
  expect(buildPatch(fields, baseline, current, session.schemas)).toStrictEqual({ alt: "b", focalX: 20, folder: A });
});

test("a field the caller may not write is never sent", () => {
  const fields: Field[] = [
    { name: "title", type: "text" },
    { name: "secret", type: "text" },
    { name: "seo", type: "group", fields: [{ name: "a", type: "text" }, { name: "b", type: "text" }] },
  ];
  const may = (path: string) => ["title", "seo", "seo.a"].includes(path);
  expect(buildPatch(fields, {}, { title: "t", secret: "s", seo: { a: "1", b: "2" } }, session.schemas, may)).toStrictEqual({
    title: "t",
    seo: { a: "1" },
  });
});

test("a field in a row the caller may not write is left out of each row, at any depth", () => {
  const fields: Field[] = [
    {
      name: "items",
      type: "array",
      fields: [
        { name: "label", type: "text" },
        { name: "flag", type: "text", default: "x", access: { create: false } },
        { name: "seo", type: "group", fields: [{ name: "a", type: "text" }, { name: "b", type: "text" }] },
        { name: "layout", type: "blocks", blocks: [{ slug: "cta", fields: [{ name: "text", type: "text" }, { name: "flag", type: "text" }] }] },
      ],
    },
  ];
  const refused = ["items.flag", "items.seo.b", "items.layout.flag"];
  const may = (p: string) => !refused.includes(p);
  const now = {
    items: [{ label: "l", flag: "x", seo: { a: "1", b: "2" }, layout: [{ id: "k", blockType: "cta", text: "t", flag: "y" }] }],
  };
  expect(buildPatch(fields, {}, now, session.schemas, may)).toStrictEqual({
    items: [{ label: "l", seo: { a: "1" }, layout: [{ id: "k", blockType: "cta", text: "t" }] }],
  });
});

test("an upload's server-set built-ins are never sent, as the schema list marks them", () => {
  const upload = permalink.find((f) => "dataOnly" in f && Array.isArray(f.dataOnly)) as unknown as { fields: Field[]; dataOnly: Field[] };
  const changed = (f: Field): unknown =>
    f.type === "group"
      ? Object.fromEntries((f.fields ?? []).map((g) => [g.name, changed(g)]))
      : f.type === "number"
        ? 7
        : f.type === "boolean" || f.type === "checkbox"
          ? true
          : "changed";
  const now = Object.fromEntries(upload.dataOnly.map((f) => [f.name, changed(f)]));
  const sent = Object.keys(buildPatch([...upload.fields, ...upload.dataOnly], {}, now, session.schemas));
  for (const k of ["filename", "mimeType", "filesize", "width", "height", "sizes", "blurhash", "sha256", "storedSha256", "hashSkipped", "url", "thumbnailURL"])
    expect(sent).not.toContain(k);
  // What the caller may set still goes.
  expect(sent).toContain("focalX");
});

test("a field in a rich text node the caller may not write is left out of each node, at any depth", () => {
  const body: Field = {
    name: "body",
    type: "richText",
    blocks: [{ slug: "note", fields: [{ name: "label", type: "text" }, { name: "tone", type: "text" }] }],
    upload: { collections: { media: { fields: [{ name: "caption", type: "text" }, { name: "credit", type: "text" }] } } },
  };
  const doc = (...content: unknown[]) => ({ type: "doc", content });
  const now = doc(
    { type: "block", attrs: { blockType: "note", fields: { label: "Hi", tone: "calm" } } },
    { type: "bulletList", content: [{ type: "listItem", content: [{ type: "upload", attrs: { relationTo: "media", value: "m1", fields: { caption: "c", credit: "x" } } }] }] },
  );
  const may = (p: string) => p !== "body.tone" && p !== "body.credit";
  expect(buildPatch([body], { body: doc({ type: "paragraph" }) }, { body: now }, session.schemas, may)).toEqual({
    body: doc(
      { type: "block", attrs: { blockType: "note", fields: { label: "Hi" } } },
      { type: "bulletList", content: [{ type: "listItem", content: [{ type: "upload", attrs: { relationTo: "media", value: "m1", fields: { caption: "c" } } }] }] },
    ),
  });
});

test("a field in a rich text node inside a row the caller may not write is left out, as the server names it", () => {
  const body: Field = {
    name: "body",
    type: "richText",
    blocks: [{ slug: "note", fields: [{ name: "label", type: "text" }, { name: "tone", type: "text" }] }],
    upload: { collections: { media: { fields: [{ name: "caption", type: "text" }, { name: "credit", type: "text" }] } } },
  };
  const fields: Field[] = [
    { name: "items", type: "array", fields: [body] },
    { name: "layout", type: "blocks", blocks: [{ slug: "text", fields: [body] }] },
  ];
  const doc = (...content: unknown[]) => ({ type: "doc", content });
  const nodes = (note: object, media: object) =>
    doc({ type: "block", attrs: { blockType: "note", fields: note } }, { type: "upload", attrs: { relationTo: "media", value: "m1", fields: media } });
  // Access answers name a node's fields after the rich text field, without row indices.
  const refused = ["items.body.tone", "items.body.credit", "layout.body.tone", "layout.body.credit"];
  const may = (p: string) => !refused.includes(p);
  const now = {
    items: [{ body: nodes({ label: "Hi", tone: "calm" }, { caption: "c", credit: "x" }) }],
    layout: [{ id: "k", blockType: "text", body: nodes({ label: "Hi", tone: "calm" }, { caption: "c", credit: "x" }) }],
  };
  expect(buildPatch(fields, {}, now, session.schemas, may)).toStrictEqual({
    items: [{ body: nodes({ label: "Hi" }, { caption: "c" }) }],
    layout: [{ id: "k", blockType: "text", body: nodes({ label: "Hi" }, { caption: "c" }) }],
  });
});

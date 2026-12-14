import { expect, test } from "vitest";
import e2eSchemas from "../../../e2e/schema.json";
import { canonicalJson } from "#lib/form/canonical.ts";
import blog from "#lib/setup/blog.json";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import { createDraft } from "./draft.svelte.ts";
import roundtrip from "./fixtures/roundtrip.json";

const entry = (schema: Schema, schemaVersion = 1): SchemaEntry => ({ id: schema.slug, schemaVersion, schema, builtin: false, dataOnly: [] });
const posts = (fields: Field[]): SchemaEntry => entry({ slug: "posts", kind: "collection", fields });
const media = () => (roundtrip as unknown as Schema[]).find((s) => s.slug === "media") as Schema;

test("every fixture round-trips byte-identical untouched", () => {
  const all = [...(roundtrip as unknown as Schema[]), ...(blog.collections as unknown as Schema[]), ...(e2eSchemas as unknown as Schema[])];
  expect(all.length).toBeGreaterThan(25);
  for (const schema of all) {
    const draft = createDraft(entry(schema));
    expect(canonicalJson(draft.schema), schema.slug).toBe(canonicalJson(schema));
    expect(draft.dirty, schema.slug).toBe(false);
    expect(draft.renames(), schema.slug).toEqual({});
  }
  // These are in the server's compact form (a Rust test checks it), so compacting changes nothing.
  for (const schema of roundtrip as unknown as Schema[])
    expect(canonicalJson(createDraft(entry(schema)).compact()), schema.slug).toBe(canonicalJson(schema));
});

test("set drops a key that returns to its default", () => {
  const draft = createDraft(posts([{ name: "title", type: "text" }]));
  const f = draft.schema.fields[0];
  draft.set(f, "required", true);
  expect(f.required).toBe(true);
  expect(draft.dirty).toBe(true);
  draft.set(f, "required", false, false);
  expect("required" in f).toBe(false);
  expect(draft.dirty).toBe(false);
});

test("set removes a parent left empty", () => {
  const draft = createDraft(posts([{ name: "title", type: "text" }]));
  const f = draft.schema.fields[0];
  draft.set(f, "admin", { description: "x" });
  expect(draft.dirty).toBe(true);
  draft.set(f.admin as Record<string, unknown>, "description", undefined);
  expect("admin" in f).toBe(false);
  expect(draft.dirty).toBe(false);

  const tab = { label: "A", admin: { description: "x" }, fields: [] };
  const t = createDraft(posts([{ type: "tabs", tabs: [tab] }]));
  const added = (t.schema.fields[0].tabs ?? [])[0] as Record<string, unknown>;
  t.set(added.admin as Record<string, unknown>, "description", undefined);
  expect("admin" in added).toBe(false);
});

test("an emptied upload or versions stays, since empty there means on", () => {
  const m = createDraft(entry({ slug: "media", fields: [], upload: true }));
  m.set(m.schema, "upload", { withMetadata: true });
  m.set(m.schema.upload as Record<string, unknown>, "withMetadata", false, false);
  expect(m.schema.upload).toEqual({});
  const c = createDraft(entry({ slug: "media", fields: [], upload: { constructorOptions: { failOn: "error" } } }));
  const constructorOptions = (c.schema.upload as { constructorOptions: Record<string, unknown> }).constructorOptions;
  c.set(constructorOptions, "failOn", undefined);
  expect(c.schema.upload).toEqual({ constructorOptions: {} });

  const v = createDraft(entry({ slug: "posts", fields: [], versions: { maxVersions: 20 } }));
  v.set(v.schema.versions as Record<string, unknown>, "maxVersions", 100);
  expect(v.schema.versions).toEqual({ maxVersions: 100 });
  v.set(v.schema.versions as Record<string, unknown>, "maxVersions", undefined);
  expect(v.schema.versions).toEqual({});
});

test("set on an object outside the draft throws", () => {
  const draft = createDraft(posts([{ name: "title", type: "text" }]));
  expect(() => draft.set({ a: 1 }, "a", undefined)).toThrow();
  const outside: Record<string, unknown> = {};
  expect(() => draft.set(outside, "a", 1)).toThrow();
  expect(outside).toEqual({});
});

test("forget drops the identities of everything under the field too", () => {
  const draft = createDraft(posts([{ name: "seo", type: "group", fields: [{ type: "row", fields: [{ name: "title", type: "text" }] }] }]));
  const seo = draft.schema.fields[0];
  const title = (seo.fields ?? [])[0].fields?.[0] as Field;
  draft.forget(seo);
  expect(draft.identityOf(seo)).toBeUndefined();
  expect(draft.identityOf(title)).toBeUndefined();
});

test("a set that doesn't empty its parent keeps it", () => {
  const draft = createDraft(posts([{ name: "title", type: "text", admin: { description: "x", placeholder: "y" } }]));
  const f = draft.schema.fields[0];
  draft.set(f.admin as Record<string, unknown>, "description", undefined);
  expect(f.admin).toEqual({ placeholder: "y" });
});

test("keys the builder doesn't edit stay put", () => {
  const source = (roundtrip as unknown as Schema[]).find((s) => s.slug === "posts") as Schema;
  const draft = createDraft(entry(source));
  draft.set(draft.schema.fields[0], "label", "Headline");
  draft.set(draft.schema.labels as Record<string, unknown>, "plural", "Articles");
  expect(draft.schema.access).toEqual(source.access);
  expect(draft.schema.admin?.preview).toEqual(source.admin?.preview);
  expect(draft.schema.fields[0].access).toEqual(source.fields[0].access);

  const m = createDraft(entry(media()));
  m.set(m.schema.upload as Record<string, unknown>, "mimeTypes", ["image/*"]);
  expect((m.schema.upload as Record<string, unknown>).skipSafeFetch).toEqual((media().upload as Record<string, unknown>).skipSafeFetch);
  expect((m.schema.upload as Record<string, unknown>).modifyResponseHeaders).toEqual(
    (media().upload as Record<string, unknown>).modifyResponseHeaders,
  );
});

test("identities survive a move between proxied lists; a duplicate has none", () => {
  const draft = createDraft(
    posts([
      { name: "title", type: "text" },
      { name: "seo", type: "group", fields: [{ name: "image", type: "text" }] },
    ]),
  );
  const [title, seo] = draft.schema.fields;
  const image = (seo.fields as Field[])[0];
  // Out of the group and to the end of the top level, then back to the front.
  (seo.fields as Field[]).splice(0, 1);
  draft.schema.fields.push(image);
  const moved = draft.schema.fields.splice(0, 1)[0];
  draft.schema.fields.unshift(moved);
  expect(draft.identityOf(draft.schema.fields[2])).toEqual({ originPath: "seo.image" });
  expect(draft.identityOf(draft.schema.fields[0])).toEqual({ originPath: "title" });
  expect(draft.schema.fields[0]).toBe(title);

  const copy = draft.duplicate(title);
  expect(copy).toEqual({ name: "title", type: "text" });
  draft.schema.fields.push(copy);
  expect(draft.identityOf(copy)).toBeUndefined();
  expect(draft.identityOf(draft.schema.fields[3])).toBeUndefined();

  draft.forget(image);
  expect(draft.identityOf(draft.schema.fields[2])).toBeUndefined();
});

test("a rename is emitted with the old path", () => {
  const draft = createDraft(posts([{ name: "subtitle", type: "text" }]));
  draft.set(draft.schema.fields[0], "name", "strapline");
  expect(draft.renames()).toEqual({ subtitle: "strapline" });
});

test("a rename back clears it", () => {
  const draft = createDraft(posts([{ name: "subtitle", type: "text" }]));
  draft.set(draft.schema.fields[0], "name", "strapline");
  draft.set(draft.schema.fields[0], "name", "subtitle");
  expect(draft.renames()).toEqual({});
  expect(draft.dirty).toBe(false);
});

test("a swap emits both", () => {
  const draft = createDraft(
    posts([
      { name: "a", type: "text" },
      { name: "b", type: "text" },
    ]),
  );
  draft.set(draft.schema.fields[0], "name", "b");
  draft.set(draft.schema.fields[1], "name", "a");
  expect(draft.renames()).toEqual({ a: "b", b: "a" });
});

test("parent and child renames use old names in every key", () => {
  const draft = createDraft(posts([{ name: "seo", type: "group", fields: [{ name: "title", type: "text" }] }]));
  const seo = draft.schema.fields[0];
  draft.set(seo, "name", "meta");
  draft.set((seo.fields as Field[])[0], "name", "headline");
  expect(draft.renames()).toEqual({ seo: "meta", "seo.title": "headline" });
});

test("a rename inside an array row's fields", () => {
  const draft = createDraft(posts([{ name: "items", type: "array", fields: [{ name: "label", type: "text" }] }]));
  draft.set((draft.schema.fields[0].fields as Field[])[0], "name", "title");
  expect(draft.renames()).toEqual({ "items.label": "title" });
});

test("a rename through layout fields uses the data path", () => {
  const draft = createDraft(
    posts([
      { type: "row", fields: [{ name: "left", type: "text" }] },
      { type: "collapsible", label: "More", fields: [{ name: "note", type: "text" }] },
      {
        type: "tabs",
        tabs: [
          { label: "Main", fields: [{ name: "lede", type: "text" }] },
          { name: "meta", label: "Meta", fields: [{ name: "keywords", type: "text" }] },
        ],
      },
    ]),
  );
  const [row, collapsible, tabs] = draft.schema.fields;
  draft.set((row.fields as Field[])[0], "name", "start");
  draft.set((collapsible.fields as Field[])[0], "name", "aside");
  const [main, meta] = tabs.tabs ?? [];
  draft.set(main.fields[0], "name", "intro");
  draft.set(meta, "name", "seo");
  draft.set(meta.fields[0], "name", "terms");
  expect(draft.renames()).toEqual({ left: "start", note: "aside", lede: "intro", meta: "seo", "meta.keywords": "terms" });
});

test("a rename inside a block type names the type", () => {
  const draft = createDraft(
    posts([{ name: "layout", type: "blocks", blocks: [{ slug: "hero", fields: [{ name: "heading", type: "text" }] }, { blockRef: "callout" }] }]),
  );
  const hero = (draft.schema.fields[0].blocks as { fields: Field[] }[])[0];
  draft.set(hero.fields[0], "name", "title");
  expect(draft.renames()).toEqual({ "layout.hero.heading": "title" });
});

test("a rename inside a rich text upload node names the collection", () => {
  const draft = createDraft(
    posts([
      {
        name: "body",
        type: "richText",
        blocks: [{ slug: "quote", fields: [{ name: "text", type: "text" }] }],
        upload: { collections: { media: { fields: [{ name: "caption", type: "text" }] } } },
      },
    ]),
  );
  const body = draft.schema.fields[0] as Field & { blocks: { fields: Field[] }[]; upload: { collections: Record<string, { fields: Field[] }> } };
  draft.set(body.upload.collections.media.fields[0], "name", "alt");
  draft.set(body.blocks[0].fields[0], "name", "quote");
  expect(draft.renames()).toEqual({ "body.@media.caption": "alt", "body.quote.text": "quote" });
});

test("a shared block's own field renames from its root", () => {
  const draft = createDraft(entry({ slug: "callout", kind: "block", fields: [{ name: "heading", type: "text" }] }));
  draft.set(draft.schema.fields[0], "name", "title");
  expect(draft.renames()).toEqual({ heading: "title" });
});

test("new and duplicated fields have no identity", () => {
  const draft = createDraft(posts([{ name: "title", type: "text" }]));
  draft.schema.fields.push({ name: "subtitle", type: "text" });
  draft.schema.fields.push(draft.duplicate(draft.schema.fields[0]));
  draft.set(draft.schema.fields[2], "name", "title2");
  expect(draft.identityOf(draft.schema.fields[1])).toBeUndefined();
  expect(draft.identityOf(draft.schema.fields[2])).toBeUndefined();
  expect(draft.renames()).toEqual({});

  const fresh = createDraft(null, { slug: "", kind: "collection", fields: [] });
  expect(fresh.baseline).toBeNull();
  expect(fresh.version).toBe(0);
  // Not saved yet, so there's something to lose from the start.
  expect(fresh.dirty).toBe(true);
  fresh.schema.fields.push({ name: "title", type: "text" });
  expect(fresh.identityOf(fresh.schema.fields[0])).toBeUndefined();
});

test("remove then restore puts the field back where it was, with its identity", () => {
  const draft = createDraft(
    posts([
      { name: "a", type: "text" },
      { name: "b", type: "text" },
      { name: "c", type: "text" },
    ]),
  );
  const b = draft.schema.fields[1];
  const r = draft.remove(draft.schema.fields, 1);
  expect(r.field).toBe(b);
  expect(r.index).toBe(1);
  expect(draft.removed).toHaveLength(1);
  expect(draft.schema.fields.map((f) => f.name)).toEqual(["a", "c"]);
  expect(draft.dirty).toBe(true);
  draft.restore(draft.removed[0]);
  expect(draft.removed).toHaveLength(0);
  expect(draft.schema.fields.map((f) => f.name)).toEqual(["a", "b", "c"]);
  expect(draft.identityOf(draft.schema.fields[1])).toEqual({ originPath: "b" });
  expect(draft.dirty).toBe(false);
});

test("rebase makes an entry the new baseline and version", () => {
  const draft = createDraft(posts([{ name: "subtitle", type: "text" }]));
  draft.set(draft.schema.fields[0], "name", "strapline");
  draft.remove(draft.schema.fields, 0);
  draft.rebase(entry({ slug: "posts", kind: "collection", fields: [{ name: "strapline", type: "text" }] }, 2));
  expect(draft.version).toBe(2);
  expect(draft.baseline).toEqual({ slug: "posts", kind: "collection", fields: [{ name: "strapline", type: "text" }] });
  expect(draft.removed).toEqual([]);
  expect(draft.dirty).toBe(false);
  expect(draft.renames()).toEqual({});
  expect(draft.identityOf(draft.schema.fields[0])).toEqual({ originPath: "strapline" });
});

test("a field moved to another data level and renamed is new there", () => {
  const draft = createDraft(
    posts([
      { name: "title", type: "text" },
      { name: "seo", type: "group", fields: [{ name: "image", type: "text" }] },
    ]),
  );
  const title = draft.schema.fields.splice(0, 1)[0];
  (draft.schema.fields[0].fields as Field[]).push(title);
  draft.set(title, "name", "headline");
  // Out of the group too: its old parent is gone from its path, so its children are new as well.
  const seo = draft.schema.fields[0];
  draft.set(seo, "name", "meta");
  expect(draft.renames()).toEqual({ seo: "meta" });
  draft.schema.fields.push({ name: "wrap", type: "group", fields: [draft.schema.fields.splice(0, 1)[0]] });
  draft.set((seo.fields as Field[])[0], "name", "picture");
  expect(draft.renames()).toEqual({});
});

test("a named tab made unnamed moves its fields up a level", () => {
  const tabs = (): Field[] => [{ type: "tabs", tabs: [{ name: "meta", label: "Meta", fields: [{ name: "keywords", type: "text" }] }] }];
  const draft = createDraft(posts(tabs()));
  const meta = (draft.schema.fields[0].tabs ?? [])[0];
  draft.set(meta, "name", undefined);
  expect(draft.renames()).toEqual({});
  draft.set(meta.fields[0], "name", "terms");
  expect(draft.renames()).toEqual({});
});

test("a field removed and one added under its name is not a rename", () => {
  const draft = createDraft(posts([{ name: "subtitle", type: "text" }]));
  draft.remove(draft.schema.fields, 0);
  draft.schema.fields.push({ name: "subtitle", type: "textarea" });
  expect(draft.identityOf(draft.schema.fields[0])).toBeUndefined();
  expect(draft.renames()).toEqual({});
});

test("adopting their version forgets identities whose path they removed", () => {
  const draft = createDraft(
    posts([
      { name: "subtitle", type: "text" },
      { name: "summary", type: "text" },
      { name: "gone", type: "text" },
    ]),
  );
  const [subtitle, summary] = draft.schema.fields;
  draft.set(subtitle, "name", "lede");
  draft.set(subtitle, "required", true);
  draft.set(summary, "name", "excerpt");
  const removed = draft.remove(draft.schema.fields, 2);
  // They renamed subtitle to strapline and saved first.
  const theirs = { slug: "posts", kind: "collection" as const, fields: [{ name: "strapline", type: "text" }, { name: "summary", type: "text" }] };
  draft.adopt(entry(theirs, 5));
  expect(draft.version).toBe(5);
  expect(draft.baseline).toEqual(theirs);
  expect(draft.renames()).toEqual({ summary: "excerpt" });
  expect(draft.identityOf(subtitle)).toBeUndefined();
  expect(draft.identityOf(removed.field)).toBeUndefined();
  expect(draft.schema.fields.map((f) => f.name)).toEqual(["lede", "excerpt"]);
  expect(draft.dirty).toBe(true);
});

test("compact drops what the server's compact form drops", () => {
  const draft = createDraft(
    posts([
      { name: "title", type: "text", required: false, label: null, admin: { position: "main", hidden: false }, default: false } as unknown as Field,
      { name: "", type: "row", fields: [{ name: "x", type: "text", unique: null }] },
      { name: "body", type: "richText", relationTo: [], blocks: [] },
      { type: "tabs", tabs: [{ name: null, label: "A", fields: [] }] } as unknown as Field,
      { name: "cover", type: "upload", relationTo: "media", hasMany: false, displayPreview: false },
    ]),
  );
  expect(draft.compact().fields).toEqual([
    { name: "title", type: "text", default: false },
    { type: "row", fields: [{ name: "x", type: "text" }] },
    { name: "body", type: "richText" },
    { type: "tabs", tabs: [{ label: "A", fields: [] }] },
    // A preview turned off overrides the collection's, so it stays.
    { name: "cover", type: "upload", relationTo: "media", displayPreview: false },
  ]);
});

test("kept holds the fields that are the stored ones where they stand", () => {
  const draft = createDraft(posts([
    { name: "title", type: "text" },
    { name: "seo", type: "group", fields: [{ name: "image", type: "text" }] },
  ]),
  );
  const [title, seo] = draft.schema.fields;
  const image = (seo.fields as Field[])[0];
  draft.set(title, "name", "heading");
  draft.schema.fields.push({ name: "added", type: "text" });
  expect(draft.kept()).toEqual(new Set([title, seo, image]));
  // Out of its group it's new; back in, it's kept again.
  draft.schema.fields.push((seo.fields as Field[]).pop()!);
  expect(draft.kept().has(image)).toBe(false);
  (seo.fields as Field[]).push(draft.schema.fields.pop()!);
  expect(draft.kept().has(image)).toBe(true);
});

test("undo puts fields back beside the neighbours they had, in either order", () => {
  const names = (d: ReturnType<typeof createDraft>) => d.schema.fields.map((f) => f.name);
  const four = () => createDraft(posts(["a", "b", "c", "d"].map((name) => ({ name, type: "text" }))));
  // Undone in the order they were removed.
  let draft = four();
  const b = draft.remove(draft.schema.fields, 1);
  const c = draft.remove(draft.schema.fields, 1);
  draft.restore(b);
  draft.restore(c);
  expect(names(draft)).toEqual(["a", "b", "c", "d"]);
  // And the other way round.
  draft = four();
  const b2 = draft.remove(draft.schema.fields, 1);
  const c2 = draft.remove(draft.schema.fields, 1);
  draft.restore(c2);
  draft.restore(b2);
  expect(names(draft)).toEqual(["a", "b", "c", "d"]);
  // Its neighbours moved away, it goes back by index.
  draft = four();
  const b3 = draft.remove(draft.schema.fields, 1);
  draft.remove(draft.schema.fields, 0);
  draft.remove(draft.schema.fields, 0);
  draft.restore(b3);
  expect(names(draft)).toEqual(["d", "b"]);
});

test("each draft has its own reference memory, and a rebase starts it afresh", () => {
  const e = posts([{ name: "title", type: "text" }]);
  const draft = createDraft(e);
  const before = draft.refMemory;
  expect(createDraft(e).refMemory).not.toBe(before);
  draft.refMemory.set(draft.schema, new Map());
  draft.rebase(e);
  expect(draft.refMemory).not.toBe(before);
  expect(draft.refMemory.has(draft.schema)).toBe(false);
});

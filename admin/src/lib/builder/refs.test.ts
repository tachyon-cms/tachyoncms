import { expect, test } from "vitest";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import { followRename, readersOf } from "./refs.ts";

const entry = (schema: Schema): SchemaEntry => ({ id: schema.slug, schemaVersion: 1, schema, builtin: false, dataOnly: [] });

test("conditions, a slug's from, a join's on and a virtual's link follow a rename", () => {
  const schema: Schema = {
    slug: "posts",
    fields: [
      { name: "title", type: "text" },
      { name: "slug", type: "slug", from: "title" },
      { name: "author", type: "relationship", relationTo: "people" },
      { name: "authorName", type: "text", virtual: "author.name" },
      { name: "parent", type: "relationship", relationTo: "posts" },
      { name: "children", type: "join", collection: "posts", on: "parent" },
      { name: "seo", type: "group", fields: [{ name: "image", type: "text" }] },
      { name: "items", type: "array", fields: [{ name: "label", type: "text", admin: { condition: { field: "seo.image", exists: true } } }] },
      { name: "note", type: "text", admin: { condition: { field: "title", equals: "x" } } },
    ],
  };
  const f = schema.fields;
  f[0].name = "heading";
  followRename(schema, f[0], "title");
  expect(f[1].from).toBe("heading");
  expect((f[8].admin as { condition: { field: string } }).condition.field).toBe("heading");
  f[2].name = "writer";
  followRename(schema, f[2], "author");
  expect(f[3].virtual).toBe("writer.name");
  f[4].name = "up";
  followRename(schema, f[4], "parent");
  expect(f[5].on).toBe("up");
  // A group's rename carries the paths under it.
  f[6].name = "meta";
  followRename(schema, f[6], "seo");
  expect(((f[7].fields as Field[])[0].admin as { condition: { field: string } }).condition.field).toBe("meta.image");
});

test("joins and virtuals in other content types are listed, not changed", () => {
  const posts: Schema = { slug: "posts", labels: { singular: "Post", plural: "Posts" }, fields: [{ name: "name", type: "text" }] };
  const people: Schema = {
    slug: "people",
    labels: { singular: "Person", plural: "People" },
    fields: [
      { name: "post", type: "relationship", relationTo: "posts" },
      { name: "postName", label: "Post name", type: "text", virtual: "post.name" },
      { name: "other", type: "text", virtual: "post.title" },
    ],
  };
  const comments: Schema = { slug: "comments", fields: [{ name: "about", type: "join", label: "About", collection: "posts", on: "name" }] };
  expect(readersOf([entry(posts), entry(people), entry(comments)], posts, "name")).toEqual([
    "People › Post name reads this field; it must change too",
    "Comments › About reads this field; it must change too",
  ]);
  expect(readersOf([entry(posts), entry(people)], posts, "nothing")).toEqual([]);
});

const cond = (f: Field) => (f.admin as { condition: { field: string } }).condition.field;

test("a name only like the old one, and a virtual reading it elsewhere, are left alone", () => {
  const schema: Schema = {
    slug: "posts",
    fields: [
      { name: "title", type: "text" },
      { name: "titles", type: "text" },
      { name: "author", type: "relationship", relationTo: "people" },
      { name: "authorTitle", type: "text", virtual: "author.title" },
      { name: "a", type: "text", admin: { condition: { field: "titles", exists: true } } },
      { name: "comments", type: "join", collection: "comments", on: "title" },
    ],
  };
  schema.fields[0].name = "heading";
  followRename(schema, schema.fields[0], "title");
  expect(cond(schema.fields[4])).toBe("titles");
  expect(schema.fields[3].virtual).toBe("author.title");
  // A join into another collection names a path there, not here.
  expect(schema.fields[5].on).toBe("title");
});

test("while another field beside it holds the old or new name, nothing follows", () => {
  const schema: Schema = {
    slug: "posts",
    fields: [
      { name: "a", type: "text" },
      { name: "b", type: "text" },
      { name: "x", type: "text", admin: { condition: { field: "b", exists: true } } },
      { name: "y", type: "text", admin: { condition: { field: "a", exists: true } } },
    ],
  };
  const a = schema.fields[0];
  a.name = "b";
  followRename(schema, a, "a");
  a.name = "a";
  followRename(schema, a, "b");
  expect(cond(schema.fields[2])).toBe("b");
  expect(cond(schema.fields[3])).toBe("a");
});

test("a rename inside a block type follows only within that type", () => {
  const schema: Schema = {
    slug: "posts",
    fields: [
      {
        name: "layout",
        type: "blocks",
        blocks: [
          { slug: "hero", fields: [{ name: "heading", type: "text" }, { name: "sub", type: "text", admin: { condition: { field: "layout.heading", exists: true } } }] },
          { slug: "quote", fields: [{ name: "heading", type: "text" }, { name: "by", type: "text", admin: { condition: { field: "layout.heading", exists: true } } }] },
        ],
      },
    ],
  };
  const [hero, quote] = schema.fields[0].blocks as { fields: Field[] }[];
  hero.fields[0].name = "title";
  followRename(schema, hero.fields[0], "heading");
  expect(cond(hero.fields[1])).toBe("layout.title");
  expect(cond(quote.fields[1])).toBe("layout.heading");
});

test("a top-level rename carries the title, columns, search and URL", () => {
  const schema: Schema = {
    slug: "posts",
    url: "/blog/{slug}/{slugs}",
    admin: { useAsTitle: "slug", defaultColumns: ["slug", "slugs"], listSearchableFields: ["slugs", "slug"] },
    fields: [
      { name: "slug", type: "text" },
      { name: "slugs", type: "text" },
      { name: "group", type: "group", fields: [{ name: "slug", type: "text" }] },
    ],
  };
  schema.fields[0].name = "path";
  followRename(schema, schema.fields[0], "slug");
  expect(schema.url).toBe("/blog/{path}/{slugs}");
  expect(schema.admin).toEqual({ useAsTitle: "path", defaultColumns: ["path", "slugs"], listSearchableFields: ["slugs", "path"] });
  // A nested field of that name isn't one of them.
  const inner = (schema.fields[2].fields as Field[])[0];
  inner.name = "other";
  followRename(schema, inner, "slug");
  expect(schema.admin).toEqual({ useAsTitle: "path", defaultColumns: ["path", "slugs"], listSearchableFields: ["slugs", "path"] });
});

test("access rules here and filters elsewhere are listed", () => {
  const posts: Schema = {
    slug: "posts",
    labels: { singular: "Post", plural: "Posts" },
    access: { read: { or: [{ role: "admin" }, { "meta.owner": { equals: "$user.id" } }] } },
    fields: [
      { name: "meta", type: "group", fields: [{ name: "owner", type: "text" }] },
      { name: "price", label: "Price", type: "number", access: { update: { and: [{ signedIn: true }, { meta: { exists: true } }] } } },
    ],
  };
  const people: Schema = {
    slug: "people",
    labels: { singular: "Person", plural: "People" },
    fields: [
      { name: "post", label: "Post", type: "relationship", relationTo: "posts", filterOptions: { "meta.owner": { exists: true } } },
      { name: "posts", label: "Posts written", type: "join", collection: "posts", on: "author", where: { and: [{ "meta.owner": { equals: "x" } }] } },
      { name: "sorted", label: "Sorted", type: "join", collection: "posts", on: "author", defaultSort: "-meta.owner" },
      { name: "other", label: "Other", type: "join", collection: "posts", on: "author", where: { title: { exists: true } } },
    ],
  };
  expect(readersOf([entry(posts), entry(people)], posts, "meta.owner")).toEqual([
    "Posts › Access rule reads this field; it must change too",
    "People › Post reads this field; it must change too",
    "People › Posts written reads this field; it must change too",
    "People › Sorted reads this field; it must change too",
  ]);
  // Only a whole step of the path counts: "met" names nothing.
  expect(readersOf([entry(posts), entry(people)], posts, "met")).toEqual([]);
  expect(readersOf([entry(posts), entry(people)], posts, "meta")).toContain("Posts › Price's access rule reads this field; it must change too");
});

test("a two-step swap leaves each reference with the field it named", () => {
  const schema: Schema = {
    slug: "posts",
    fields: [
      { name: "a", type: "text" },
      { name: "b", type: "text" },
      { name: "slug", type: "slug", from: "a" },
      { name: "x", type: "text", admin: { condition: { field: "a", exists: true } } },
      { name: "y", type: "text", admin: { condition: { field: "b", exists: true } } },
    ],
  };
  const [a, b, slug, x, y] = schema.fields;
  // a takes b's name, then the old b takes a's.
  a.name = "b";
  followRename(schema, a, "a");
  b.name = "a";
  followRename(schema, b, "b");
  expect(cond(x)).toBe("b");
  expect(slug.from).toBe("b");
  expect(cond(y)).toBe("a");
});

test("a field named role or signedIn is read in a rule", () => {
  const posts: Schema = {
    slug: "posts",
    labels: { singular: "Post", plural: "Posts" },
    access: { read: { role: { equals: "editor" } }, update: { or: [{ role: "admin" }, { signedIn: true }] } },
    fields: [{ name: "role", type: "text" }],
  };
  expect(readersOf([entry(posts)], posts, "role")).toEqual(["Posts › Access rule reads this field; it must change too"]);
  posts.access = { update: { or: [{ role: ["admin", "editor"] }, { signedIn: false }] } };
  expect(readersOf([entry(posts)], posts, "role")).toEqual([]);
  expect(readersOf([entry(posts)], posts, "signedIn")).toEqual([]);
});

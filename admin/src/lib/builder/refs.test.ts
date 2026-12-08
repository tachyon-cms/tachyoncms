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

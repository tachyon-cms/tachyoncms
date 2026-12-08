import { expect, test } from "vitest";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import { joinSources, virtualLinks } from "./linked.ts";

const entry = (schema: Schema, dataOnly: Field[] = []): SchemaEntry => ({ id: schema.slug, schemaVersion: 1, schema, builtin: false, dataOnly });

test("a join's link field there may sit inside a repeater or a block", () => {
  const comments: Schema = {
    slug: "comments",
    fields: [
      { name: "items", type: "array", fields: [{ name: "post", type: "relationship", relationTo: "posts" }] },
      { name: "layout", type: "blocks", blocks: [{ slug: "quote", fields: [{ name: "about", type: "relationship", relationTo: "posts" }] }, { blockRef: "cta" }] },
    ],
  };
  const cta: Schema = { slug: "cta", kind: "block", fields: [{ name: "target", type: "relationship", relationTo: "posts" }] };
  const [[e, on]] = joinSources([entry(comments), entry(cta)], "posts");
  expect(e.schema.slug).toBe("comments");
  expect(on.map(([p]) => p)).toEqual(["items.post", "layout.about", "layout.target"]);
});

test("a virtual never reads itself through a link to its own collection", () => {
  const self: Field = { name: "shown", type: "text" };
  const posts: Schema = { slug: "posts", fields: [{ name: "parent", type: "relationship", relationTo: "posts" }, { name: "title", type: "text" }, self] };
  const [link] = virtualLinks(posts, [entry(posts)], self);
  expect(link.readable.map(([p]) => p)).toEqual(["title"]);
});

test("a virtual can read an upload's built-in fields", () => {
  const media: Schema = { slug: "media", upload: true, fields: [{ name: "alt", type: "text" }] };
  const posts: Schema = { slug: "posts", fields: [{ name: "cover", type: "upload", relationTo: "media" }] };
  const builtIns: Field[] = [
    { name: "filename", type: "text" },
    { name: "filesize", type: "number" },
    // Made when read, so there's nothing stored to show.
    { name: "url", type: "text", computed: true },
  ];
  const [link] = virtualLinks(posts, [entry(posts), entry(media, builtIns)]);
  expect(link.readable.map(([p]) => p)).toEqual(["alt", "filename", "filesize"]);
});

test("block types sharing a link's name give its path once", () => {
  const pages: Schema = {
    slug: "pages",
    fields: [
      {
        name: "layout",
        type: "blocks",
        blocks: [
          { slug: "hero", fields: [{ name: "target", type: "relationship", relationTo: "posts" }] },
          { slug: "cta", fields: [{ name: "target", type: "relationship", relationTo: "posts" }] },
        ],
      },
    ],
  };
  const [[, on]] = joinSources([entry(pages)], "posts");
  expect(on.map(([p]) => p)).toEqual(["layout.target"]);
});

test("a block type's link is offered when another type has a field of its name that isn't one", () => {
  const pages: Schema = {
    slug: "pages",
    fields: [
      {
        name: "layout",
        type: "blocks",
        blocks: [
          { slug: "hero", fields: [{ name: "target", type: "text" }] },
          { slug: "cta", fields: [{ name: "target", type: "relationship", relationTo: "posts" }] },
        ],
      },
    ],
  };
  const [[, on]] = joinSources([entry(pages)], "posts");
  expect(on.map(([p]) => p)).toEqual(["layout.target"]);
});

import { expect, test } from "vitest";
import type { Field, Schema } from "#lib/session.svelte.ts";
import { conditionTargets } from "./condition-targets.ts";

const ALL = ["equals", "notEquals", "in", "exists"];

/** A page with a group, a named tab, a row, a list with a nested list, blocks and rich text. */
function page(): Schema {
  return {
    slug: "pages",
    fields: [
      { name: "title", type: "text", label: "Title" },
      { name: "seo", type: "group", label: "SEO", fields: [{ name: "metaTitle", type: "text", label: "Meta title" }] },
      { type: "row", fields: [{ name: "kind", type: "select", label: "Kind", options: ["a", "b"] }] },
      { type: "tabs", tabs: [{ name: "extra", label: "Extra", fields: [{ name: "note", type: "textarea", label: "Note" }] }] },
      {
        name: "items",
        type: "array",
        label: "Items",
        fields: [
          { name: "label", type: "text", label: "Label" },
          { name: "subs", type: "array", label: "Subs", fields: [{ name: "x", type: "number", label: "X" }] },
        ],
      },
      {
        name: "layout",
        type: "blocks",
        label: "Layout",
        blocks: [
          { slug: "hero", labels: { singular: "Hero" }, fields: [{ name: "style", type: "radio", label: "Style", options: ["a"] }, { name: "heading", type: "text", label: "Heading" }] },
          { slug: "quote", fields: [{ name: "by", type: "text", label: "By" }] },
        ],
      },
      { name: "body", type: "richText", label: "Body", upload: { collections: { media: { fields: [{ name: "caption", type: "text", label: "Caption" }] } } } },
    ],
  };
}
const field = (s: Schema, ...names: string[]): Field => {
  let list = s.fields;
  let f: Field | undefined;
  for (const n of names) {
    f = list.find((x) => x.name === n) ?? list.flatMap((x) => x.fields ?? x.tabs?.flatMap((t) => t.fields) ?? []).find((x) => x.name === n);
    list = f?.fields ?? ((f?.blocks as { fields: Field[] }[] | undefined)?.flatMap((b) => b.fields) ?? []);
  }
  return f!;
};
const paths = (s: Schema, f: Field, at: string) => conditionTargets(s, f, at).map((x) => x.path);

test("targets leave out groups, this field and its children", () => {
  const s = page();
  const title = field(s, "title");
  const out = paths(s, title, "");
  expect(out).not.toContain("title");
  expect(out).not.toContain("seo");
  expect(out).not.toContain("extra");
  expect(out).toEqual(["seo.metaTitle", "kind", "extra.note", "items", "layout", "body"]);
  // A list leaves out itself and what's in it; a layout row what's in it.
  expect(paths(s, field(s, "items"), "")).toEqual(["title", "seo.metaTitle", "kind", "extra.note", "layout", "body"]);
  expect(paths(s, s.fields[2], "")).not.toContain("kind");
  // Labels name the way there.
  expect(conditionTargets(s, title, "").find((x) => x.path === "seo.metaTitle")?.label).toBe("SEO › Meta title");
});

test("inside a list only the same row's fields are offered", () => {
  const s = page();
  const label = field(s, "items", "label");
  expect(paths(s, label, "items")).toEqual(["title", "seo.metaTitle", "kind", "extra.note", "items", "items.subs", "layout", "body"]);
  const x = field(s, "items", "subs", "x");
  expect(paths(s, x, "items.subs")).toContain("items.label");
  // A block type reaches its own fields only; another type's stay out.
  const heading = field(s, "layout", "heading");
  const there = paths(s, heading, "layout.hero");
  expect(there).toContain("layout.style");
  expect(there).not.toContain("layout.by");
  expect(there).not.toContain("items.label");
  // An upload node's fields are reached from inside that node.
  expect(paths(s, field(s, "title"), "")).not.toContain("body.caption");
  const caption = (s.fields[6].upload as { collections: { media: { fields: Field[] } } }).collections.media.fields[0];
  expect(paths(s, caption, "body.@media")).toEqual(["title", "seo.metaTitle", "kind", "extra.note", "items", "layout", "body"]);
});

test("lists and rich text offer only has a value / is empty", () => {
  const s = page();
  const ops = Object.fromEntries(conditionTargets(s, field(s, "title"), "").map((x) => [x.path, x.ops]));
  expect(ops.items).toEqual(["exists"]);
  expect(ops.layout).toEqual(["exists"]);
  expect(ops.body).toEqual(["exists"]);
  expect(ops.kind).toEqual(ALL);
  expect(ops["seo.metaTitle"]).toEqual(ALL);
  // Is one of needs an editor that holds several; a textarea's doesn't.
  expect(ops["extra.note"]).toEqual(["equals", "notEquals", "exists"]);
});

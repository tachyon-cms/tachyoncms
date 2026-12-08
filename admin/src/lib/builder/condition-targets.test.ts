import { expect, test } from "vitest";
import type { Field, Schema } from "#lib/session.svelte.ts";
import { checkSchema } from "./checks.ts";
import { conditionTargets } from "./condition-targets.ts";
import { levelOf } from "./moves.ts";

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
  expect(paths(s, label, "items")).toEqual(["title", "seo.metaTitle", "kind", "extra.note", "items.subs", "layout", "body"]);
  const x = field(s, "items", "subs", "x");
  expect(paths(s, x, "items.subs")).toContain("items.label");
  // A block type reaches its own fields only; another type's stay out.
  const heading = field(s, "layout", "heading");
  const there = paths(s, heading, "layout.hero");
  expect(there).toContain("layout.style");
  expect(there).not.toContain("layout.by");
  expect(there).not.toContain("items.label");
  // The lists around a field aren't offered: inside a row they always have a value.
  expect(there).not.toContain("layout");
  expect(paths(s, x, "items.subs")).not.toContain("items");
  expect(paths(s, x, "items.subs")).not.toContain("items.subs");
  // An upload node's fields are reached from inside that node.
  expect(paths(s, field(s, "title"), "")).not.toContain("body.caption");
  const caption = (s.fields[6].upload as { collections: { media: { fields: Field[] } } }).collections.media.fields[0];
  expect(paths(s, caption, "body.@media")).toEqual(["title", "seo.metaTitle", "kind", "extra.note", "items", "layout"]);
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

test("a field holding a list of values offers only has a value / is empty", () => {
  const s: Schema = {
    slug: "posts",
    fields: [
      { name: "title", type: "text" },
      { name: "tags", type: "text", hasMany: true },
      { name: "scores", type: "number", hasMany: true },
      { name: "sizes", type: "select", options: ["s"], multiple: true },
      { name: "people", type: "relationship", relationTo: "users", hasMany: true },
      { name: "files", type: "upload", relationTo: "media", hasMany: true },
    ],
  };
  const ops = Object.fromEntries(conditionTargets(s, s.fields[0], "").map((x) => [x.path, x.ops]));
  for (const p of ["tags", "scores", "sizes", "people", "files"]) expect(ops[p], p).toEqual(["exists"]);
});

test("every target and test offered is a condition the checks take", () => {
  const message = "Show this only when a field it can reach has a value: not itself, a group, or a field in another list";
  // Each field or layout field of the page with the list it sits in.
  const all = (list: Field[], out: [Field, Field[]][] = []): [Field, Field[]][] => {
    for (const f of list) {
      out.push([f, list]);
      if (f.fields) all(f.fields, out);
      for (const tab of f.tabs ?? []) all(tab.fields, out);
      for (const b of (f.blocks ?? []) as { fields?: Field[] }[]) if (b.fields) all(b.fields, out);
      for (const n of Object.values((f.upload as { collections?: Record<string, { fields: Field[] }> } | undefined)?.collections ?? {})) all(n.fields, out);
    }
    return out;
  };
  const base = page();
  const count = all(base.fields).length;
  let tried = 0;
  for (let i = 0; i < count; i++) {
    const probe = page();
    const [f, list] = all(probe.fields)[i];
    for (const t of conditionTargets(probe, f, levelOf(probe, list)))
      for (const op of t.ops) {
        f.admin = { condition: { field: t.path, ...(op === "exists" ? { exists: true } : op === "in" ? { in: [] } : { [op]: null }) } };
        const errors = checkSchema(probe, [{ id: "pages", schemaVersion: 1, schema: probe, builtin: false, dataOnly: [] }]);
        expect(errors.filter((e) => e.message === message), `${f.name ?? f.type} → ${t.path} ${op}`).toEqual([]);
        tried++;
      }
    delete f.admin;
  }
  expect(tried).toBeGreaterThan(100);
});

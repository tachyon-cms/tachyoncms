import { expect, test } from "vitest";
import { zonedTime } from "#lib/edit/state.ts";
import type { Field } from "#lib/session.svelte.ts";
import { labelFor, MAX_JSON, rowsOf, type Change } from "./diff";

const fields: Field[] = [
  { name: "title", type: "text" },
  { name: "seo", label: "SEO", type: "group", fields: [{ name: "title", type: "text" }] },
  { name: "gallery", type: "array", fields: [{ name: "image", type: "upload", relationTo: "media" }] },
  {
    name: "layout",
    type: "blocks",
    blocks: [
      { slug: "hero", labels: { singular: "Hero" }, fields: [{ name: "heading", type: "text" }] },
      { slug: "quote", labels: { singular: "Quote" }, fields: [{ name: "text", type: "textarea" }] },
    ],
  },
  { name: "body", type: "richText" },
  { name: "featured", type: "boolean" },
  { name: "author", type: "relationship", relationTo: "users" },
  { name: "meta", type: "json" },
  { name: "when", type: "date" },
  { name: "stage", type: "select", options: ["draft", { label: "In review", value: "in_review" }] },
  { name: "stages", type: "select", hasMany: true, options: [{ label: "One", value: "one" }, "two"] },
  { name: "ref", type: "relationship", relationTo: ["users", "pages"] },
];
const after = {
  layout: [
    { id: "r2", blockType: "quote", text: "Q" },
    { id: "r1", blockType: "hero", heading: "H" },
  ],
};
const links = new Map([["users:u1", { title: "Ana" }]]);
const ctx = { after, links, schemas: [], zone: "UTC" };
const ch = (c: Partial<Change> & { path: string }): Change => ({ op: "changed", before: null, after: null, rowId: null, ...c });
const one = (c: Change) => rowsOf(fields, [c], ctx)[0];

test("labels follow groups, rows and blocks", () => {
  expect(labelFor(fields, "seo.title", [])).toEqual({ text: "SEO › Title", known: true });
  expect(labelFor(fields, "gallery.2", [])).toEqual({ text: "Gallery › Row 3", known: true });
  expect(labelFor(fields, "gallery.0.image", [])).toEqual({ text: "Gallery › Row 1 › Image", known: true });
  expect(labelFor(fields, "layout.1", [], after)).toEqual({ text: "Layout › Hero (row 2)", known: true });
  expect(labelFor(fields, "layout.1.heading", [], after)).toEqual({ text: "Layout › Hero (row 2) › Heading", known: true });
  expect(labelFor(fields, "layout.1", [])).toEqual({ text: "Layout › Row 2", known: true });
  expect(labelFor(fields, "layout.1.heading", [])).toEqual({ text: "Layout › Row 2 › Heading", known: true });
  expect(labelFor(fields, "gone.x", [])).toEqual({ text: "gone.x", known: false });
  expect(labelFor(fields, "title.x", [])).toEqual({ text: "title.x", known: false });
  expect(labelFor(fields, "gallery.x", [])).toEqual({ text: "gallery.x", known: false });
});

test("values read as people read them", () => {
  expect(one(ch({ path: "featured", before: false, after: true }))).toMatchObject({ kind: "value", before: "No", after: "Yes" });
  expect(one(ch({ path: "author", before: "u9", after: "u1" }))).toMatchObject({ before: "u9", after: "Ana" });
  expect(one(ch({ path: "stage", before: "draft", after: "in_review" }))).toMatchObject({ before: "draft", after: "In review" });
  expect(one(ch({ path: "stages", before: ["one"], after: ["one", "two"] }))).toMatchObject({ before: "One", after: "One, two" });
  const poly = (relationTo: string, value: string) => ({ relationTo, value });
  expect(one(ch({ path: "ref", before: poly("pages", "p1"), after: poly("users", "u1") }))).toMatchObject({ kind: "value", before: "p1", after: "Ana" });
  const iso = "2026-12-24T09:02:00.000Z";
  expect(one(ch({ path: "when", op: "added", after: iso }))).toMatchObject({ before: "—", after: zonedTime(iso, "UTC") });
  expect(one(ch({ path: "title", before: "Spring sale", after: "Spring sale 2027" }))).toMatchObject({
    label: "Title",
    known: true,
    before: "Spring sale",
    after: "Spring sale 2027",
  });
  const big = { text: "x".repeat(3000) };
  const row = one(ch({ path: "meta", before: { a: 1 }, after: big }));
  expect(row.kind).toBe("json");
  expect(row.before).toBe('{"a":1}');
  expect(row.after).toHaveLength(MAX_JSON + 1);
  expect(row.full).toEqual({ before: '{"a":1}', after: JSON.stringify(big) });
  expect(one(ch({ path: "meta", before: { a: 1 }, after: { a: 2 } })).full).toBeUndefined();
  const odd = one(ch({ path: "seo", before: "x".repeat(3000), after: ["not", "a", "group"] }));
  expect(odd).toMatchObject({ label: "SEO", kind: "json", after: '["not","a","group"]' });
  expect(odd.before).toHaveLength(MAX_JSON + 1);
  expect(one(ch({ path: "gone", before: "a", after: "b" }))).toMatchObject({ label: "gone", known: false, before: "a", after: "b" });
});

test("rich text compares as words, formatting-only says so", () => {
  const para = (...content: unknown[]) => ({ type: "doc", content: [{ type: "paragraph", content }] });
  const plain = para({ type: "text", text: "Hello world" });
  const bold = para({ type: "text", text: "Hello " }, { type: "text", text: "world", marks: [{ type: "bold" }] });
  const f = one(ch({ path: "body", before: plain, after: bold }));
  expect(f).toMatchObject({ kind: "rich", formatOnly: true, before: "Hello world", after: "Hello world" });
  expect(f.parts?.every((p) => p.kind === "same")).toBe(true);
  const w = one(ch({ path: "body", before: plain, after: para({ type: "text", text: "Hello there" }) }));
  expect(w.formatOnly).toBe(false);
  expect(w.parts).toEqual([
    { kind: "same", text: "Hello " },
    { kind: "del", text: "world" },
    { kind: "ins", text: "there" },
  ]);
});

test("added and removed rows show a dash", () => {
  expect(one(ch({ path: "seo.title", op: "added", after: "New" }))).toMatchObject({ before: "—", after: "New" });
  expect(one(ch({ path: "seo.title", op: "removed", before: "Old" }))).toMatchObject({ before: "Old", after: "—" });
  const gone = one(ch({ path: "layout.2", op: "removed", before: { id: "r3", blockType: "hero", heading: "Big" }, rowId: "r3" }));
  expect(gone).toMatchObject({ label: "Layout › Hero (row 3)", kind: "row", before: "Hero: Big", after: "—" });
  const added = one(ch({ path: "gallery.1", op: "added", after: { id: "g2", image: "m1" }, rowId: "g2" }));
  expect(added).toMatchObject({ label: "Gallery › Row 2", kind: "row", before: "—", after: "Row 2" });
});

test("a reorder shows both orders by row title", () => {
  expect(one(ch({ path: "layout", before: ["r1", "r2"], after: ["r2", "r1"] }))).toMatchObject({
    label: "Layout",
    kind: "reorder",
    before: "Hero: H, Quote: Q",
    after: "Quote: Q, Hero: H",
  });
  expect(one(ch({ path: "gallery", before: ["a", "b", "c"], after: ["c", "a", "b"] }))).toMatchObject({
    kind: "reorder",
    before: "Row 1, Row 2, Row 3",
    after: "Row 3, Row 1, Row 2",
  });
  // Rows without an id come as null: each keeps its own place.
  expect(one(ch({ path: "gallery", before: [null, "b", null], after: ["b", null, null] }))).toMatchObject({
    before: "Row 1, Row 2, Row 3",
    after: "Row 2, Row 1, Row 3",
  });
});

test("a reorder numbers rows by their old place, around rows removed in the same save", () => {
  // Old list a, x, b, c: x removed, d added, the kept rows now c, a, b.
  const changes = [
    ch({ path: "gallery.0", op: "added", after: { id: "d" }, rowId: "d" }),
    ch({ path: "gallery.1", op: "removed", before: { id: "x" }, rowId: "x" }),
    ch({ path: "gallery", before: ["a", "b", "c"], after: ["c", "a", "b"] }),
  ];
  expect(rowsOf(fields, changes, ctx)[2]).toMatchObject({
    kind: "reorder",
    before: "Row 1, Row 3, Row 4",
    after: "Row 4, Row 1, Row 3",
  });
});

import { expect, test } from "vitest";
import { session, type Field } from "#lib/session.svelte.ts";
import { prune, splitSidebar, whereConditionsHold } from "./layout.ts";

test("sidebar position only at the top level", () => {
  const side: Field = { name: "status", type: "text", admin: { position: "sidebar" } };
  const nested: Field = { name: "inner", type: "text", admin: { position: "sidebar" } };
  const group: Field = { name: "seo", type: "group", fields: [nested] };
  const row: Field = { type: "row", admin: { position: "sidebar" }, fields: [{ name: "a", type: "text" }] };
  const title: Field = { name: "title", type: "text" };
  const { main, sidebar } = splitSidebar([title, side, group, row]);
  expect(main).toEqual([title, group]);
  expect(sidebar).toEqual([side, row]);
  // Inside a group it stays where it is.
  expect(main[1].fields).toEqual([nested]);
});

test("prune keeps what may be shown, by data path, and drops emptied layouts", () => {
  const fields: Field[] = [
    { type: "row", fields: [{ name: "a", type: "text" }, { name: "secret", type: "text" }] },
    { type: "row", fields: [{ name: "secret2", type: "text" }] },
    {
      type: "tabs",
      tabs: [
        { name: "seo", label: "SEO", fields: [{ name: "title", type: "text" }, { name: "secret", type: "text" }] },
        { label: "Hidden", fields: [{ name: "secret3", type: "text" }] },
      ],
    },
    { name: "g", type: "group", admin: { readOnly: true }, fields: [{ name: "x", type: "text" }] },
  ];
  const seen: string[] = [];
  const out = prune(fields, (f, path) => (seen.push(path), !path.includes("secret")), session.schemas);
  expect(seen).toContain("seo.title");
  expect(seen).toContain("g.x");
  expect(out).toEqual([
    { type: "row", fields: [{ name: "a", type: "text" }] },
    { type: "tabs", tabs: [{ name: "seo", label: "SEO", fields: [{ name: "title", type: "text" }] }] },
    // A read-only container's children are read-only too, wherever that's asked.
    { name: "g", type: "group", admin: { readOnly: true }, fields: [{ name: "x", type: "text", admin: { readOnly: true } }] },
  ]);
});

test("prune marks children read-only under a read-only row or collapsible", () => {
  const leaf: Field = { name: "a", type: "text" };
  const out = prune(
    [
      { type: "row", admin: { readOnly: true }, fields: [leaf] },
      { type: "collapsible", label: "C", admin: { readOnly: true }, fields: [{ name: "b", type: "text" }] },
    ],
    () => true, session.schemas,
  );
  expect(out[0].fields).toEqual([{ ...leaf, admin: { readOnly: true } }]);
  expect(out[1].fields).toEqual([{ name: "b", type: "text", admin: { readOnly: true } }]);
});

test("prune walks into rows by paths without indices, and resolves shared blocks", () => {
  session.schemas = [
    { id: "b", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "cta", kind: "block", fields: [{ name: "text", type: "text" }, { name: "secret", type: "text" }] } },
  ];
  const fields: Field[] = [
    { name: "items", type: "array", fields: [{ name: "a", type: "text" }, { name: "b", type: "text" }] },
    { name: "layout", type: "blocks", blocks: [{ blockRef: "cta" }] },
  ];
  const asked: string[] = [];
  const out = prune(fields, (f, path) => (asked.push(path), !["items.b", "layout.secret"].includes(path)), session.schemas);
  expect(asked).toEqual(["items", "items.a", "items.b", "layout", "layout.text", "layout.secret"]);
  expect(out[0].fields).toEqual([{ name: "a", type: "text" }]);
  expect(out[1].blocks).toEqual([{ slug: "cta", labels: undefined, fields: [{ name: "text", type: "text" }] }]);
  session.schemas = [];
});

test("whereConditionsHold leaves a list's rows to decide for themselves", () => {
  const inner: Field = { name: "href", type: "url", admin: { condition: { field: "items.kind", equals: "linked" } } };
  const out = whereConditionsHold([{ name: "items", type: "array", fields: [inner] }], { items: [] }, session.schemas);
  expect(out[0].fields).toEqual([inner]);
});

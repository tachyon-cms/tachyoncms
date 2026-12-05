import { expect, test } from "vitest";
import type { Field } from "#lib/session.svelte.ts";
import { prune, splitSidebar } from "./layout.ts";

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
  const out = prune(fields, (f, path) => (seen.push(path), !path.includes("secret")));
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
    () => true,
  );
  expect(out[0].fields).toEqual([{ ...leaf, admin: { readOnly: true } }]);
  expect(out[1].fields).toEqual([{ name: "b", type: "text", admin: { readOnly: true } }]);
});

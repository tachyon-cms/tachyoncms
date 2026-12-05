import { expect, test } from "vitest";
import type { Field } from "#lib/session.svelte.ts";
import { mapErrors } from "./errors.ts";

const HIDDEN = "a field you can't see needs fixing; ask someone who can see it";

test("blocks.2.heading opens the row and its tab", () => {
  const tab = { label: "Content", fields: [{ name: "blocks", type: "blocks", blocks: [{ slug: "hero", fields: [{ name: "heading", type: "text" }] }] }] };
  const fields: Field[] = [{ name: "title", type: "text" }, { type: "tabs", tabs: [{ label: "Other", fields: [] }, tab] }];
  const doc = { blocks: [{ blockType: "hero" }, { blockType: "hero" }, { blockType: "hero" }] };
  const m = mapErrors([{ path: "blocks.2.heading", message: "is required" }], fields, { doc, schema: fields });
  expect([...m.open]).toEqual([tab, "blocks.2"]);
  expect([...m.byPath]).toEqual([["blocks.2.heading", ["is required"]]]);
  expect(m.summary).toEqual([{ label: "Heading", message: "is required", target: "blocks.2.heading" }]);
});

test("an unmatched path is listed with its label", () => {
  const schema: Field[] = [
    { name: "kind", type: "text" },
    { name: "needed", type: "text", label: "Needed thing", required: true, admin: { condition: { field: "kind", equals: "x" } } },
    { name: "secret", type: "text" },
  ];
  // What the form shows: `secret` isn't readable, and `needed` is hidden by its condition.
  const fields = schema.slice(0, 2);
  const m = mapErrors(
    [
      { path: "needed", message: "is required" },
      { path: "secret", message: "is too long" },
      { path: "gone.away", message: "is wrong" },
      { path: "", message: HIDDEN },
    ],
    fields,
    { doc: { kind: "y" }, schema },
  );
  expect(m.summary).toEqual([
    { label: "Needed thing", message: "is required" },
    { label: "Secret", message: "is too long" },
    { label: "gone.away", message: "is wrong" },
    { label: "", message: HIDDEN },
  ]);
  expect(m.byPath.size).toBe(0);
  expect(m.open.size).toBe(0);
});

test("content.3.attrs.fields.caption maps to the node's field", () => {
  // The rich text field is `body`, so the server writes the node as `body.content.3`.
  const fields: Field[] = [
    {
      name: "body",
      type: "richText",
      upload: { collections: { media: { fields: [{ name: "caption", type: "text", label: "Caption" }] } } },
    },
  ];
  const node = { type: "upload", attrs: { relationTo: "media", value: "m", fields: {} } };
  const doc = { body: { type: "doc", content: [{ type: "paragraph" }, { type: "paragraph" }, { type: "paragraph" }, node] } };
  const path = "body.content.3.attrs.fields.caption";
  const m = mapErrors([{ path, message: "is required" }], fields, { doc, schema: fields });
  expect([...m.open]).toEqual(["body.content.3"]);
  expect(m.byPath.get(path)).toEqual(["is required"]);
  expect(m.summary).toEqual([{ label: "Caption", message: "is required", target: path }]);
});

test("a path into a field's value marks the field; groups and collapsibles nest", () => {
  const box: Field = { type: "collapsible", label: "More", fields: [{ name: "seo", type: "group", fields: [{ name: "title", type: "text" }] }] };
  const fields: Field[] = [{ name: "tags", type: "text", hasMany: true }, { type: "row", fields: [box] }];
  const m = mapErrors(
    [
      { path: "tags.1", message: "is too long" },
      { path: "seo.title", message: "is required" },
      { path: "seo.title", message: "is taken" },
    ],
    fields,
    { doc: {}, schema: fields },
  );
  expect([...m.byPath]).toEqual([
    ["tags", ["is too long"]],
    ["seo.title", ["is required", "is taken"]],
  ]);
  expect([...m.open]).toEqual([box]);
  expect(m.summary.map((s) => s.target)).toEqual(["tags", "seo.title", "seo.title"]);
});

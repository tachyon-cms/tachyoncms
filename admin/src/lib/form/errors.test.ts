import { expect, test } from "vitest";
import { type Field, session } from "#lib/session.svelte.ts";
import { mapErrors } from "./errors.ts";

const HIDDEN = "a field you can't see needs fixing; ask someone who can see it";

test("blocks.2.heading opens the row and its tab", () => {
  const tab = { label: "Content", fields: [{ name: "blocks", type: "blocks", blocks: [{ slug: "hero", fields: [{ name: "heading", type: "text" }] }] }] };
  const fields: Field[] = [{ name: "title", type: "text" }, { type: "tabs", tabs: [{ label: "Other", fields: [] }, tab] }];
  const doc = { blocks: [{ blockType: "hero" }, { blockType: "hero" }, { blockType: "hero" }] };
  const m = mapErrors([{ path: "blocks.2.heading", message: "is required" }], fields, { doc, schema: fields }, session.schemas);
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
    { doc: { kind: "y" }, schema }, session.schemas,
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
  const m = mapErrors([{ path, message: "is required" }], fields, { doc, schema: fields }, session.schemas);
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
    { doc: {}, schema: fields }, session.schemas,
  );
  expect([...m.byPath]).toEqual([
    ["tags", ["is too long"]],
    ["seo.title", ["is required", "is taken"]],
  ]);
  expect([...m.open]).toEqual([box]);
  expect(m.summary.map((s) => s.target)).toEqual(["tags", "seo.title", "seo.title"]);
});

test("a field in a row that a condition hides, or that can't be read, is listed by its label without a link", () => {
  const kind = { name: "kind", type: "text" };
  const x = { name: "x", type: "text", label: "Extra", admin: { condition: { field: "blocks.kind", equals: "a" } } };
  const secret = { name: "secret", type: "text", label: "Secret note" };
  const schema: Field[] = [{ name: "blocks", type: "blocks", blocks: [{ slug: "hero", fields: [kind, x, secret] }] }];
  // As drawn: `secret` isn't readable.
  const fields: Field[] = [{ name: "blocks", type: "blocks", blocks: [{ slug: "hero", fields: [kind, x] }] }];
  const doc = { blocks: [{ blockType: "hero", kind: "b" }] };
  const m = mapErrors(
    [
      { path: "blocks.0.x", message: "is required" },
      { path: "blocks.0.secret", message: "is too long" },
      { path: "blocks.0.blockType", message: "isn't a block type" },
      { path: "blocks.0", message: "is wrong" },
    ],
    fields,
    { doc, schema }, session.schemas,
  );
  expect(m.summary).toEqual([
    { label: "Extra", message: "is required" },
    { label: "Secret note", message: "is too long" },
    { label: "Blocks", message: "isn't a block type", target: "blocks" },
    { label: "Blocks", message: "is wrong", target: "blocks" },
  ]);
  expect([...m.byPath.keys()]).toEqual(["blocks"]);
});

test("a path into the value of a field that isn't drawn takes that field's label", () => {
  const schema: Field[] = [{ name: "secret", type: "text", label: "Secret tags", hasMany: true }];
  const m = mapErrors([{ path: "secret.1", message: "is too long" }], [], { doc: {}, schema }, session.schemas);
  expect(m.summary).toEqual([{ label: "Secret tags", message: "is too long" }]);
});

test("an array row's own field named blockType is the field's, not the list's", () => {
  const fields: Field[] = [{ name: "items", type: "array", fields: [{ name: "blockType", type: "text", label: "Type" }] }];
  const m = mapErrors([{ path: "items.0.blockType", message: "is required" }], fields, { doc: { items: [{}] }, schema: fields }, session.schemas);
  expect(m.summary).toEqual([{ label: "Type", message: "is required", target: "items.0.blockType" }]);
  expect([...m.open]).toEqual(["items.0"]);
});

test("rich text structure lands on the rich text field; a node's fields, on theirs", () => {
  const fields: Field[] = [
    { name: "kind", type: "text" },
    {
      name: "body",
      type: "richText",
      blocks: [
        {
          slug: "quote",
          fields: [
            { name: "cite", type: "text", label: "Cite" },
            { name: "extra", type: "text", label: "Extra", admin: { condition: { field: "body.cite", exists: true } } },
          ],
        },
      ],
    },
  ];
  const quote = { type: "block", attrs: { blockType: "quote", fields: {} } };
  const doc = { body: { type: "doc", content: [{ type: "paragraph" }, { type: "paragraph" }, { type: "paragraph" }, { ...quote, content: [{}, {}] }] } };
  const at = (path: string) => mapErrors([{ path, message: "is wrong" }], fields, { doc, schema: fields }, session.schemas).summary[0];
  for (const path of ["body.content.3", "body.content.3.attrs", "body.content.3.attrs.fields", "body.content.3.content.1"])
    expect(at(path), path).toEqual({ label: "Body", message: "is wrong", target: "body" });
  expect(at("body.content.3.attrs.fields.cite")).toEqual({ label: "Cite", message: "is wrong", target: "body.content.3.attrs.fields.cite" });
  // `extra` shows only once `cite` has a value.
  expect(at("body.content.3.attrs.fields.extra")).toEqual({ label: "Extra", message: "is wrong" });
});

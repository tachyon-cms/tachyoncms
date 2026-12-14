import { beforeEach, expect, test } from "vitest";
import { type Field, type Schema, session } from "#lib/session.svelte.ts";
import { expandBlockRef, locate, visible } from "./conditions.ts";
import conditionFixtures from "./fixtures/conditions.json";

type Fixture = { name: string; schemas: Schema[]; doc: Record<string, unknown>; field: string; expected: boolean };
const fixtures = conditionFixtures as unknown as Fixture[];

beforeEach(() => (session.schemas = []));

test.each(fixtures.map((f) => [f.name, f] as const))("%s", (_name, f) => {
  session.schemas = f.schemas.map((schema) => ({ id: schema.slug, schemaVersion: 1, schema, builtin: false, dataOnly: [] }));
  const collection = f.schemas.at(-1)!;
  const found = locate(collection.fields, f.field, f.doc, session.schemas);
  expect(found, "the fixture's field is in its schema").toBeTruthy();
  const condition = (found!.field.admin as { condition?: never }).condition;
  expect(condition, "the fixture's field has a condition").toBeTruthy();
  expect(visible(condition!, found!.lists, f.doc)).toBe(f.expected);
});

test("locate names each enclosing list, outermost first", () => {
  const f = fixtures.find((x) => x.field === "items.0.subs.1.y")!;
  expect(locate(f.schemas[0].fields, f.field, f.doc, session.schemas)?.lists).toEqual([
    { name: "items", row: "items.0" },
    { name: "items.subs", row: "items.0.subs.1" },
  ]);
});

test("locate finds nothing in a block row that isn't there", () => {
  const fields: Field[] = [{ name: "layout", type: "blocks", blocks: [{ slug: "cta", fields: [{ name: "sub", type: "array", fields: [{ name: "y", type: "text" }] }] }] }];
  expect(locate(fields, "layout.9.sub.0.y", { layout: [] }, session.schemas)).toBeUndefined();
});

test("expandBlockRef prefixes a shared block's conditions at every depth, as expand_placed does", () => {
  const fields: Field[] = [
    { name: "style", type: "text", admin: { condition: { field: "kind", equals: 1 } } },
    { type: "row", admin: { condition: { field: "style", exists: true } }, fields: [{ name: "a", type: "text" }] },
    {
      name: "g",
      type: "group",
      fields: [{ name: "b", type: "text", admin: { width: "50%", condition: { field: "g.c", exists: true } } }],
    },
    { name: "plain", type: "text" },
    { type: "tabs", tabs: [{ name: "t", label: "T", fields: [{ name: "x", type: "text", admin: { condition: { field: "t.y", exists: true } } }] }] },
    { name: "list", type: "blocks", blocks: [{ slug: "q", fields: [{ name: "x", type: "text", admin: { condition: { field: "list.y", exists: true } } }] }, { blockRef: "other" }] },
    {
      name: "body",
      type: "richText",
      upload: { collections: { media: { fields: [{ name: "x", type: "text", admin: { condition: { field: "body.y", exists: true } } }] } } },
    },
  ];
  const out = expandBlockRef(fields, "page.layout");
  const cond = (f: Field | undefined) => (f?.admin as { condition?: { field: string } } | undefined)?.condition?.field;
  expect(out.map(cond)).toEqual(["page.layout.kind", "page.layout.style", undefined, undefined, undefined, undefined, undefined]);
  expect(cond(out[4].tabs![0].fields[0])).toBe("page.layout.t.y");
  expect(cond((out[5].blocks as { fields: Field[] }[])[0].fields[0])).toBe("page.layout.list.y");
  expect((out[5].blocks as unknown[])[1]).toEqual({ blockRef: "other" });
  expect(cond((out[6].upload as { collections: Record<string, { fields: Field[] }> }).collections.media.fields[0])).toBe("page.layout.body.y");
  expect(out[2].fields![0].admin).toEqual({ width: "50%", condition: { field: "page.layout.g.c", exists: true } });
  // The block's own schema is left as it was.
  expect((fields[0].admin as { condition: { field: string } }).condition.field).toBe("kind");
});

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
  const found = locate(collection.fields, f.field, f.doc);
  expect(found, "the fixture's field is in its schema").toBeTruthy();
  const condition = (found!.field.admin as { condition?: never }).condition;
  expect(condition, "the fixture's field has a condition").toBeTruthy();
  expect(visible(condition!, found!.lists, f.doc)).toBe(f.expected);
});

test("locate names each enclosing list, outermost first", () => {
  const f = fixtures.find((x) => x.field === "items.0.subs.1.y")!;
  expect(locate(f.schemas[0].fields, f.field, f.doc)?.lists).toEqual([
    { name: "items", row: "items.0" },
    { name: "items.subs", row: "items.0.subs.1" },
  ]);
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
  ];
  const out = expandBlockRef(fields, "page.layout");
  expect(out.map((f) => (f.admin as { condition?: { field: string } } | undefined)?.condition?.field)).toEqual([
    "page.layout.kind",
    "page.layout.style",
    undefined,
    undefined,
  ]);
  expect(out[2].fields![0].admin).toEqual({ width: "50%", condition: { field: "page.layout.g.c", exists: true } });
  // The block's own schema is left as it was.
  expect((fields[0].admin as { condition: { field: string } }).condition.field).toBe("kind");
});

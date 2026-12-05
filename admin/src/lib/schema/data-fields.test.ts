import { expect, test } from "vitest";
import type { Field } from "#lib/session.svelte.ts";
import { dataFields } from "./data-fields.ts";
import fixtures from "./fixtures/data-fields.json";

test.each(fixtures.map((f) => [f.name, f] as const))("dataFields fixtures: %s", (_, f) =>
  expect(dataFields(f.fields as Field[])).toStrictEqual(f.data),
);

test("dataFields doesn't change what it's given", () => {
  const fields: Field[] = [{ type: "row", fields: [{ name: "a", type: "text" }] }];
  const copy = structuredClone(fields);
  dataFields(fields);
  expect(fields).toStrictEqual(copy);
});

import { expect, test } from "vitest";
import e2eSchemas from "../../../e2e/schema.json";
import en from "#lib/i18n/en.json";
import blog from "#lib/setup/blog.json";
import type { Schema, SchemaEntry } from "#lib/session.svelte.ts";
import { checkSchema, RULES } from "./checks.ts";
import fixture from "./fixtures/schema-checks.json";

type Expected = null | { path?: string; code?: string; message?: string };
type Case = { name: string; via?: "post" | "put"; others?: Schema[]; schema: Schema; expected: Expected };

const cases = fixture.cases as unknown as Case[];
const entryOf = (schema: Schema): SchemaEntry => ({ id: schema.slug, schemaVersion: 1, schema, builtin: false, dataOnly: [] });
const ruleOf = (name: string) => name.slice(0, name.indexOf(":"));

test.each(cases)("$name", ({ schema, others, expected }) => {
  const world = (others ?? []).map(entryOf);
  // A refusal with a code but no path (a 409) is about other schemas, so the admin puts it at "".
  const want = expected === null ? null : (expected.path ?? "");
  expect(checkSchema(schema, world)[0]?.path ?? null).toBe(want);
});

test("every rule has a refused and an accepted case", () => {
  for (const rule of RULES) {
    const mine = cases.filter((c) => ruleOf(c.name) === rule);
    expect(mine.some((c) => c.expected !== null), rule).toBe(true);
    expect(mine.some((c) => c.expected === null), rule).toBe(true);
  }
  expect(cases.filter((c) => !RULES.includes(ruleOf(c.name))).map((c) => c.name)).toEqual([]);
});

test("every message is a builder.check key", () => {
  // These keys have no placeholders, so t() gives each text as en.json has it.
  const texts = new Set(Object.entries(en).flatMap(([k, text]) => (k.startsWith("builder.check.") ? [text] : [])));
  const messages = cases.flatMap(({ schema, others }) => checkSchema(schema, (others ?? []).map(entryOf)).map((e) => e.message));
  expect(messages.length).toBeGreaterThan(50);
  expect(messages.filter((m) => !texts.has(m))).toEqual([]);
  expect(texts.size).toBe(RULES.length);
});

// Both are applied whole by the server: the starter on setup, the e2e schema before each run.
test("the Blog starter and the e2e schema raise nothing", () => {
  const users: Schema = { slug: "users", fields: [{ name: "name", type: "text" }] };
  for (const set of [blog.collections, e2eSchemas] as unknown as Schema[][]) {
    const world = [users, ...set].map(entryOf);
    for (const schema of set) expect(checkSchema(schema, world), schema.slug).toEqual([]);
  }
});

test("a rule refused deep inside is still reported after an earlier field's", () => {
  const schema: Schema = {
    slug: "posts",
    fields: [
      { name: "a", type: "text", minLength: 5, maxLength: 1 },
      { name: "g", type: "group", fields: [{ name: "n", type: "number", min: 3, max: 1 }] },
    ],
  };
  expect(checkSchema(schema, []).map((e) => e.path)).toEqual(["fields.0.maxLength", "fields.1.fields.0.max"]);
  expect(checkSchema(schema, [])[0].message).toBe("Max length must be at least Min length");
});

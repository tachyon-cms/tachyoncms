import { expect, test } from "vitest";
import e2eSchemas from "../../../e2e/schema.json";
import builder from "#lib/i18n/builder.json";
import blog from "#lib/setup/blog.json";
import business from "#lib/setup/business.json";
import docs from "#lib/setup/docs.json";
import type { Schema, SchemaEntry } from "#lib/session.svelte.ts";
import { checkSchema, RULES } from "./checks.ts";
import fixture from "./fixtures/schema-checks.json";
import roundtrip from "./fixtures/roundtrip.json";

type Expected = null | { path?: string; code?: string; message?: string };
type Case = { name: string; via?: "post" | "put"; builtin?: boolean; others?: Schema[]; schema: Schema; expected: Expected };

const cases = fixture.cases as unknown as Case[];
const entryOf = (schema: Schema): SchemaEntry => ({ id: schema.slug, schemaVersion: 1, schema, builtin: false, dataOnly: [] });
const ruleOf = (name: string) => name.slice(0, name.indexOf(":"));

const texts = builder as Record<string, string>;
/** The schemas a case makes first; a later entry of the same slug is a change to it. */
const worldOf = (others: Schema[] = []) => others.filter((s, i) => !others.slice(i + 1).some((x) => x.slug === s.slug)).map(entryOf);
const run = ({ schema, others, via, builtin }: Case) => checkSchema(schema, worldOf(others), { new: via !== "put", builtin });

test.each(cases)("$name", (c) => {
  const errors = run(c);
  // A refusal with a code but no path (a 409) is about other schemas, so the admin puts it at "".
  const want = c.expected === null ? null : (c.expected.path ?? "");
  expect(errors[0]?.path ?? null).toBe(want);
  // The key is built from the case's rule, so it's read from builder.json rather than through t().
  if (c.expected !== null) expect(errors[0].message).toBe(texts[`builder.check.${ruleOf(c.name)}`]);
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
  // These keys have no placeholders, so t() gives each text as builder.json has it.
  const texts = new Set(Object.entries(builder).flatMap(([k, text]) => (k.startsWith("builder.check.") ? [text] : [])));
  const messages = cases.flatMap((c) => run(c).map((e) => e.message));
  expect(messages.length).toBeGreaterThan(50);
  expect(messages.filter((m) => !texts.has(m))).toEqual([]);
  expect(texts.size).toBe(RULES.length);
});

// All are applied whole by the server: the starters on setup, the e2e schema before each run.
test("the starters and the e2e schema raise nothing", () => {
  const users: Schema = { slug: "users", fields: [{ name: "name", type: "text" }] };
  for (const set of [blog.collections, business.collections, docs.collections, e2eSchemas] as unknown as Schema[][]) {
    const world = [users, ...set].map(entryOf);
    for (const schema of set) expect(checkSchema(schema, world), schema.slug).toEqual([]);
  }
});

test("the roundtrip fixtures raise nothing beside stubs of what they link to", () => {
  const stubs: Schema[] = [
    { slug: "pages", fields: [{ name: "title", type: "text" }] },
    { slug: "comments", fields: [{ name: "post", type: "relationship", relationTo: "posts" }] },
  ];
  const set = roundtrip as unknown as Schema[];
  const world = [...stubs, ...set].map(entryOf);
  for (const schema of set.filter((s) => s.slug !== "users")) expect(checkSchema(schema, world), schema.slug).toEqual([]);
});

// The server checks a shared block when it's saved, so no route can store one that fails in
// place; schema_paths.rs sets one up in SQL and finds the refusal at the reference.
test("an error inside a shared block is reported at the reference", () => {
  const broken: Schema = { slug: "cta", kind: "block", fields: [{ name: "1x", type: "text" }] };
  const page: Schema = { slug: "pages", fields: [{ name: "title", type: "text" }, { name: "layout", type: "blocks", blocks: [{ slug: "hero", fields: [] }, { blockRef: "cta" }] }] };
  expect(checkSchema(page, [entryOf(broken)]).map((e) => e.path)).toEqual(["fields.1.blocks.1"]);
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

test("each error names its rule, so a control can find its own without reading the words", () => {
  const schema: Schema = { slug: "posts", fields: [{ name: "size", type: "select", options: ["a", "a"] }] };
  expect(checkSchema(schema, [entryOf(schema)])).toEqual([{ path: "fields.0", rule: "options", message: texts["builder.check.options"] }]);
});

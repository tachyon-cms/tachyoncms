// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { SvelteMap } from "svelte/reactivity";
import { afterEach, beforeEach, expect, test } from "vitest";
import { type Access, type Field, type SchemaEntry, session } from "#lib/session.svelte.ts";
import Fields from "./Fields.svelte";
import { FORM, type FormContext } from "./props.ts";

// The builder's editor view draws the form from a draft schema list the session doesn't hold
// (D10): the form's context carries it, and every editor reads it from there.

const entry = (schema: SchemaEntry["schema"]): SchemaEntry => ({ id: schema.slug, schemaVersion: 1, builtin: false, dataOnly: [], schema });
const draft: SchemaEntry[] = [
  entry({
    slug: "quote",
    kind: "block",
    labels: { singular: "Quote" },
    fields: [
      { name: "text", type: "text", default: "Hello" },
      { name: "cite", type: "text", admin: { condition: { field: "text", equals: "show" } } },
    ],
  }),
  entry({ slug: "writers", labels: { singular: "Author", plural: "Authors" }, admin: { useAsTitle: "name" }, fields: [{ name: "name", type: "text" }] }),
];
const fields: Field[] = [
  { name: "content", type: "blocks", blocks: [{ blockRef: "quote" }] },
  { name: "writer", type: "relationship", relationTo: "writers" },
];

beforeEach(() =>
  Object.assign(session, {
    schemas: [],
    access: { collections: { writers: { read: true, fields: { name: { read: true } } } }, globals: {}, schemas: true, users: false } as unknown as Access,
  }),
);
afterEach(cleanup);

function draw(start: Record<string, unknown>) {
  let value = $state(start);
  const context: FormContext = { mode: "edit", links: new SvelteMap(), fields, invalid: new SvelteMap(), schemas: draft, doc: () => value };
  const props = {
    fields,
    path: "",
    get value() {
      return value;
    },
    set value(v) {
      value = v;
    },
  };
  render(Fields, { props, context: new Map([[FORM, context]]) });
  return () => $state.snapshot(value);
}

test("a block type only the context holds resolves", () => {
  draw({ content: [{ blockType: "quote", text: "x" }] });
  expect((screen.getByLabelText("Text") as HTMLInputElement).value).toBe("x");
});

test("a condition on a field of a context-only shared block resolves", async () => {
  draw({ content: [{ blockType: "quote", text: "x" }] });
  expect(screen.queryByLabelText("Cite")).toBeNull();
  await fireEvent.input(screen.getByLabelText("Text"), { target: { value: "show" } });
  expect(screen.getByLabelText("Cite")).toBeTruthy();
});

test("a link to a context-only collection gets its labels", () => {
  draw({});
  expect(screen.getByPlaceholderText("Search Authors")).toBeTruthy();
});

test("defaults of a context-only shared block fill a new row", async () => {
  const value = draw({});
  await fireEvent.click(screen.getByRole("button", { name: "Add block" }));
  await fireEvent.click(screen.getByRole("button", { name: "Quote" }));
  expect(value().content).toEqual([{ blockType: "quote", text: "Hello" }]);
});

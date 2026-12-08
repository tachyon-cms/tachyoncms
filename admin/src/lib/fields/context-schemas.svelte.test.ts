// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { SvelteMap } from "svelte/reactivity";
import { afterEach, beforeEach, expect, test } from "vitest";
import { mapErrors } from "#lib/form/errors.ts";
import { applyDefaults } from "#lib/form/values.ts";
import { type Access, type Field, type SchemaEntry, session } from "#lib/session.svelte.ts";
import Fields from "./Fields.svelte";
import { failuresOf } from "./invalid.svelte.ts";
import { whereConditionsHold } from "./layout.ts";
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
  // A shared block holding a list of another shared block.
  entry({ slug: "wrap", kind: "block", fields: [{ name: "inner", type: "blocks", blocks: [{ blockRef: "quote" }] }] }),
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

test("a context-only shared block's own condition shows and hides its field", async () => {
  draw({ content: [{ blockType: "quote", text: "x" }] });
  expect(screen.queryByLabelText("Cite")).toBeNull();
  await fireEvent.input(screen.getByLabelText("Text"), { target: { value: "show" } });
  expect(screen.getByLabelText("Cite")).toBeTruthy();
});

test("a link to a context-only collection gets its labels", () => {
  draw({});
  expect(screen.getByPlaceholderText("Search Authors")).toBeTruthy();
});

test("a context-only block type is offered, and its new row takes its defaults", async () => {
  const value = draw({});
  await fireEvent.click(screen.getByRole("button", { name: "Add block" }));
  await fireEvent.click(screen.getByRole("button", { name: "Quote" }));
  expect(value().content).toEqual([{ blockType: "quote", text: "Hello" }]);
});

// The plain modules the form calls take the list as an argument: these reach them without a
// component, so nothing but the argument can supply the draft.
const empty = (f: Field, path: string) => (f.name === "text" && !path.endsWith("cite") ? "Text is empty" : undefined);

test("a save's checks find a field inside a context-only block", () => {
  const doc = { content: [{ blockType: "quote", text: "" }] };
  // Unpruned, the row's fields come from the shared block itself (conditions.ts `blockFields`).
  expect(failuresOf(fields, new SvelteMap(), empty, draft, doc)).toContainEqual({ path: "content.0.text", message: "Text is empty" });
  // Pruned, the shared block comes back resolved (layout.ts `prune`).
  const pruned = whereConditionsHold(fields, doc, draft);
  expect((pruned[0].blocks as { slug: string }[]).map((b) => b.slug)).toEqual(["quote"]);
  expect(failuresOf(pruned, new SvelteMap(), empty, draft, doc)).toContainEqual({
    path: "content.0.text",
    message: "Text is empty",
  });
});

test("a refused save's errors find a field inside a context-only block", () => {
  const doc = { content: [{ blockType: "quote", text: "" }] };
  const errors = [{ path: "content.0.text", message: "Too short" }];
  // Drawn (`place`), and named by the schema when nothing drawn shows it (`locate`).
  expect(mapErrors(errors, fields, { doc, schema: fields }, draft).byPath.get("content.0.text")).toEqual(["Too short"]);
  expect(mapErrors(errors, [], { doc, schema: fields }, draft).summary).toEqual([{ label: "Text", message: "Too short" }]);
});

test("defaults reach a context-only block inside a context-only block", () => {
  const outer: Field[] = [{ name: "outer", type: "blocks", blocks: [{ blockRef: "wrap" }] }];
  const doc = { outer: [{ blockType: "wrap", inner: [{ blockType: "quote" }] }] };
  expect(applyDefaults(outer, doc, draft)).toEqual({ outer: [{ blockType: "wrap", inner: [{ blockType: "quote", text: "Hello" }] }] });
});

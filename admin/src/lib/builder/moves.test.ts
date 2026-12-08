import { expect, test } from "vitest";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
import { createDraft } from "./draft.svelte.ts";
import { levelOf, moveField, stepDown, stepUp, targets } from "./moves.ts";

const posts = (fields: Field[]): SchemaEntry => ({ id: "posts", schemaVersion: 1, schema: { slug: "posts", kind: "collection", fields }, builtin: false, dataOnly: [] });
const fixture = () =>
  createDraft(
    posts([
      { name: "title", type: "text", label: "Title" },
      { name: "subtitle", type: "text", label: "Subtitle" },
      { type: "collapsible", label: "SEO", fields: [{ name: "slug", type: "text", label: "Slug" }] },
      { name: "meta", type: "group", label: "Meta", fields: [{ name: "description", type: "text", label: "Description" }] },
    ]),
  );

test("into and out of a collapsible is the same level", () => {
  const draft = fixture();
  const top = draft.schema.fields;
  const inner = top[2].fields as Field[];
  expect(levelOf(draft.schema, top)).toBe("");
  expect(levelOf(draft.schema, inner)).toBe("");
  const subtitle = top[1];
  const into = targets(draft.schema, subtitle).same.find((t) => t.label === "Inside SEO");
  expect(into).toBeDefined();
  expect(moveField(draft, { list: top, index: 1 }, into!)).toEqual({ across: false });
  expect(inner.map((f) => f.name)).toEqual(["subtitle", "slug"]);
  expect(draft.renames()).toEqual({});
  expect(draft.identityOf(subtitle)).toEqual({ originPath: "subtitle" });
  const out = targets(draft.schema, subtitle).same.find((t) => t.label === "Top of the list");
  expect(moveField(draft, { list: inner, index: 0 }, out!)).toEqual({ across: false });
  expect(top.map((f) => f.name)[0]).toBe("subtitle");
  expect(draft.renames()).toEqual({});
});

test("into a group is across levels and forgets the identity", () => {
  const draft = fixture();
  const top = draft.schema.fields;
  const subtitle = top[1];
  const meta = top[3];
  expect(levelOf(draft.schema, meta.fields as Field[])).toBe("meta");
  const into = targets(draft.schema, subtitle).other.find((t) => t.label === "After Description");
  expect(into?.level).toBe("meta");
  expect(moveField(draft, { list: top, index: 1 }, into!)).toEqual({ across: true });
  expect((meta.fields as Field[]).map((f) => f.name)).toEqual(["description", "subtitle"]);
  expect(draft.identityOf(subtitle)).toBeUndefined();
  expect(draft.renames()).toEqual({});
});

test("targets list same-level places first, others apart", () => {
  const draft = fixture();
  const { same, other } = targets(draft.schema, draft.schema.fields[1]);
  expect(same.map((t) => t.label)).toEqual(["Top of the list", "After SEO", "After Meta", "Inside SEO", "After Slug"]);
  expect(other.map((t) => t.label)).toEqual(["Inside Meta", "After Description"]);
  expect(same.every((t) => t.level === "") && other.every((t) => t.level === "meta")).toBe(true);
  // A field can't go inside itself.
  const meta = targets(draft.schema, draft.schema.fields[3]);
  expect([...meta.same, ...meta.other].some((t) => t.list === draft.schema.fields[3].fields)).toBe(false);
});

test("a named tab is a level, an unnamed one isn't", () => {
  const draft = createDraft(
    posts([
      { name: "title", type: "text" },
      {
        type: "tabs",
        tabs: [
          { label: "Main", fields: [{ name: "body", type: "text" }] },
          { name: "extra", label: "Extra", fields: [{ name: "note", type: "text" }] },
        ],
      },
    ]),
  );
  const tabs = draft.schema.fields[1].tabs ?? [];
  expect(levelOf(draft.schema, tabs[0].fields)).toBe("");
  expect(levelOf(draft.schema, tabs[1].fields)).toBe("extra");
  const { same, other } = targets(draft.schema, draft.schema.fields[0]);
  expect(same.some((t) => t.label === "Inside Main")).toBe(true);
  expect(other.map((t) => t.label)).toEqual(["Inside Extra", "After note"]);
});

test("stepUp at a container's top steps out; stepDown into an adjacent container", () => {
  const draft = fixture();
  const top = draft.schema.fields;
  const inner = top[2].fields as Field[];
  expect(stepUp(draft.schema, inner, 0)).toMatchObject({ list: top, index: 2, label: "After Subtitle" });
  expect(stepDown(draft.schema, inner, 0)).toMatchObject({ list: top, index: 3, label: "After SEO" });
  expect(stepDown(draft.schema, top, 1)).toMatchObject({ list: inner, index: 0, label: "Inside SEO" });
  expect(stepUp(draft.schema, top, 3)).toMatchObject({ list: inner, index: 1, label: "After Slug" });
  expect(stepUp(draft.schema, top, 1)).toMatchObject({ list: top, index: 0, label: "Top of the list" });
  expect(stepDown(draft.schema, top, 0)).toMatchObject({ list: top, index: 2, label: "After Subtitle" });
  // A group is another level: no step into it, out of it, or past either edge.
  expect(stepUp(draft.schema, top, 0)).toBeNull();
  expect(stepDown(draft.schema, top, 3)).toBeNull();
  const meta = top[3].fields as Field[];
  expect(stepUp(draft.schema, meta, 0)).toBeNull();
  expect(stepDown(draft.schema, meta, 0)).toBeNull();
  // stepDown next to a group passes it.
  expect(stepDown(draft.schema, top, 2)).toMatchObject({ list: top, index: 4, label: "After Meta" });
});

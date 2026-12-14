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

test("into a group is across levels, and back again is the same field", () => {
  const draft = fixture();
  const top = draft.schema.fields;
  const subtitle = top[1];
  const meta = top[3];
  expect(levelOf(draft.schema, meta.fields as Field[])).toBe("meta");
  const into = targets(draft.schema, subtitle).other.find((t) => t.label === "After Description");
  expect(into?.level).toBe("meta");
  draft.set(subtitle, "name", "sub");
  expect(draft.renames()).toEqual({ subtitle: "sub" });
  expect(moveField(draft, { list: top, index: 1 }, into!)).toEqual({ across: true });
  expect((meta.fields as Field[]).map((f) => f.name)).toEqual(["description", "sub"]);
  // New there: no rename, so the server starts it empty.
  expect(draft.renames()).toEqual({});
  // Moved back to its own level, it's the stored field again, rename and all (undoing a move).
  const back = targets(draft.schema, subtitle).other.find((t) => t.label === "After Title");
  expect(moveField(draft, { list: meta.fields as Field[], index: 1 }, back!)).toEqual({ across: true });
  expect(top.map((f) => f.name)).toEqual(["title", "sub", undefined, "meta"]);
  expect(draft.renames()).toEqual({ subtitle: "sub" });
});

test("a row and a tabs field are named in words", () => {
  const draft = createDraft(
    posts([
      { name: "title", type: "text" },
      { type: "row", fields: [{ name: "a", type: "text" }] },
      { type: "tabs", tabs: [{ label: "Main", fields: [{ name: "b", type: "text" }] }] },
    ]),
  );
  const labels = targets(draft.schema, draft.schema.fields[0]).same.map((t) => t.label);
  expect(labels).toContain("Inside Side by side (row)");
  expect(labels).toContain("After Side by side (row)");
  expect(labels).toContain("After Tabs");
  expect(labels).toContain("Inside Main");
});

test("each target says which container it's in", () => {
  const draft = fixture();
  const { same, other } = targets(draft.schema, draft.schema.fields[1]);
  expect([...same, ...other].map((t) => t.in)).toEqual(["", "", "", "SEO", "SEO", "Meta", "Meta"]);
});

test("a place where the name is taken or the kind isn't allowed is no target", () => {
  const draft = createDraft(
    posts([
      { name: "description", type: "text" },
      { name: "slug", type: "slug", from: "description" },
      { name: "comments", type: "join", collection: "comments", on: "post" },
      { type: "row", fields: [{ name: "note", type: "text" }] },
      { name: "meta", type: "group", fields: [{ name: "description", type: "text" }, { name: "note", type: "text" }] },
      { name: "items", type: "array", fields: [{ name: "label", type: "text" }] },
    ]),
  );
  const [description, slug, comments, row] = draft.schema.fields;
  const meta = draft.schema.fields[4].fields as Field[];
  const items = draft.schema.fields[5].fields as Field[];
  // Same-level places can't clash, so they all stay.
  expect(targets(draft.schema, description).same.length).toBeGreaterThan(0);
  // meta already has a description; items doesn't.
  expect(targets(draft.schema, description).other.some((t) => t.list === meta)).toBe(false);
  expect(targets(draft.schema, description).other.some((t) => t.list === items)).toBe(true);
  // A row brings its fields' names along: note is taken in meta.
  expect(targets(draft.schema, row).other.some((t) => t.list === meta)).toBe(false);
  // A slug lives at the top only; a join stays out of lists.
  expect(targets(draft.schema, slug).other).toEqual([]);
  expect(targets(draft.schema, comments).other.some((t) => t.list === items)).toBe(false);
  expect(targets(draft.schema, comments).other.some((t) => t.list === meta)).toBe(true);
});

test("targets list same-level places first, others apart", () => {
  const draft = fixture();
  const { same, other } = targets(draft.schema, draft.schema.fields[1]);
  expect(same.map((t) => t.label)).toEqual(["Top of the list", "After SEO", "After Meta", "Inside SEO", "After Slug"]);
  expect(other.map((t) => t.label)).toEqual(["Inside Meta", "After Description"]);
  expect(same.every((t) => t.level === "") && other.every((t) => t.level === "meta")).toBe(true);
  // A field can't go inside itself, nor anywhere under it.
  const nested = createDraft(
    posts([{ name: "meta", type: "group", fields: [{ type: "collapsible", label: "More", fields: [{ name: "note", type: "text" }] }] }, { name: "title", type: "text" }]),
  );
  const group = nested.schema.fields[0];
  const under = [group.fields, (group.fields as Field[])[0].fields];
  const all = targets(nested.schema, group);
  expect([...all.same, ...all.other].some((t) => under.includes(t.list))).toBe(false);
  expect(all.other).toEqual([]);
});

test("each array, block type and upload node is its own level", () => {
  const draft = createDraft(
    posts([
      { name: "items", type: "array", fields: [{ name: "label", type: "text" }] },
      {
        name: "layout",
        type: "blocks",
        blocks: [
          { slug: "hero", fields: [{ name: "heading", type: "text" }] },
          { slug: "cta", fields: [{ name: "text", type: "text" }] },
        ],
      },
      { name: "body", type: "richText", upload: { collections: { media: { fields: [{ name: "caption", type: "text" }] } } } },
    ]),
  );
  const [items, layout, body] = draft.schema.fields;
  const [hero, cta] = layout.blocks as { fields: Field[] }[];
  const media = (body.upload as { collections: { media: { fields: Field[] } } }).collections.media;
  expect(levelOf(draft.schema, items.fields as Field[])).toBe("items");
  expect(levelOf(draft.schema, hero.fields)).toBe("layout.hero");
  expect(levelOf(draft.schema, cta.fields)).toBe("layout.cta");
  expect(levelOf(draft.schema, media.fields)).toBe("body.@media");
  const { same, other } = targets(draft.schema, hero.fields[0]);
  expect(same).toEqual([]);
  expect(other.filter((t) => t.list === cta.fields).map((t) => t.level)).toEqual(["layout.cta", "layout.cta"]);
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
  // A move down in the same list lands after the next field, not two past it.
  expect(moveField(draft, { list: top, index: 0 }, stepDown(draft.schema, top, 0)!)).toEqual({ across: false });
  expect(top.map((f) => f.name ?? f.label)).toEqual(["subtitle", "title", "SEO", "meta"]);
});

test("a field defaulting to the signed-in user stays at the top", () => {
  const draft = createDraft(
    posts([
      { name: "owner", type: "relationship", relationTo: "users", default: "$user.id" },
      { name: "meta", type: "group", fields: [{ name: "note", type: "text" }] },
    ]),
  );
  expect(targets(draft.schema, draft.schema.fields[0]).other).toEqual([]);
});

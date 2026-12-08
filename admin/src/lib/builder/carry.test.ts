import { expect, test } from "vitest";
import type { Field, SchemaEntry } from "#lib/session.svelte.ts";
import { carry } from "./carry.ts";

// What the editor view keeps of what was typed when the draft changes (D10): values whose
// field keeps its name and kind, at every depth.

const steps = (type: string): Field[] => [{ name: "steps", type: "array", fields: [{ name: "text", type }, { name: "note", type: "text" }] }];

test("a repeater's sub-field that changes kind drops its values; its siblings keep theirs", () => {
  const typed = { steps: [{ text: "Mix", note: "Slowly" }, { text: "Bake" }] };
  expect(carry(steps("text"), steps("text"), typed, [], [])).toEqual(typed);
  expect(carry(steps("text"), steps("richText"), typed, [], [])).toEqual({ steps: [{ note: "Slowly" }, {}] });
});

test("a block row keeps what its type still has, through a shared block in the new list", () => {
  const old: Field[] = [{ name: "layout", type: "blocks", blocks: [{ slug: "hero", fields: [{ name: "heading", type: "text" }, { name: "size", type: "number" }] }] }];
  const now: Field[] = [{ name: "layout", type: "blocks", blocks: [{ blockRef: "hero" }] }];
  const shared: SchemaEntry[] = [
    { id: "hero", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "hero", kind: "block", fields: [{ name: "heading", type: "text" }, { name: "size", type: "text" }] } },
  ];
  const typed = { layout: [{ blockType: "hero", heading: "Hi", size: 2 }, { blockType: "gone", x: 1 }] };
  expect(carry(old, now, typed, [], shared)).toEqual({ layout: [{ blockType: "hero", heading: "Hi" }] });
});

test("a group keeps the leaves that still fit; a renamed field starts again", () => {
  const old: Field[] = [{ name: "seo", type: "group", fields: [{ name: "title", type: "text" }, { name: "desc", type: "text" }] }];
  const now: Field[] = [{ name: "seo", type: "group", fields: [{ name: "title", type: "text" }, { name: "summary", type: "text" }] }];
  expect(carry(old, now, { seo: { title: "T", desc: "D" } }, [], [])).toEqual({ seo: { title: "T" } });
});

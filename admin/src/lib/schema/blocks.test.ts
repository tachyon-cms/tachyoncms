import { beforeEach, expect, test } from "vitest";
import { conditionOf } from "#lib/form/conditions.ts";
import { session, type Field } from "#lib/session.svelte.ts";
import { copyRow, newRow, resolveBlocks, rowTitle } from "./blocks.ts";

const callout: Field[] = [
  { name: "tone", type: "select", options: ["info", "warning"] },
  { name: "code", type: "text", admin: { condition: { field: "tone", equals: "warning" } } },
];
beforeEach(() => {
  session.schemas = [
    { id: "b", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "callout", kind: "block", labels: { singular: "Callout" }, fields: callout } },
  ];
});

const blocks: Field = {
  name: "layout",
  type: "blocks",
  blocks: [{ blockRef: "callout" }, { slug: "quote", fields: [{ name: "quote", type: "textarea" }] }, { blockRef: "missing" }],
};

test("shared block conditions prefixed", () => {
  const [shared, inline] = resolveBlocks(blocks, session.schemas, "page.layout");
  expect(shared.slug).toBe("callout");
  expect(shared.labels?.singular).toBe("Callout");
  expect(conditionOf(shared.fields[1])?.field).toBe("page.layout.tone");
  // The shared schema itself is left as it was.
  expect(conditionOf(callout[1])?.field).toBe("tone");
  expect(inline).toMatchObject({ slug: "quote", fields: [{ name: "quote" }] });
});

test("a block the caller can't see is left out, and resolving twice changes nothing", () => {
  const once = resolveBlocks(blocks, session.schemas, "layout");
  expect(once.map((b) => b.slug)).toEqual(["callout", "quote"]);
  const twice = resolveBlocks({ ...blocks, blocks: once }, session.schemas, "layout");
  expect(twice).toEqual(once);
});

test("duplicate block drops id", () => {
  const nested: Field[] = [
    { name: "title", type: "text" },
    { name: "inner", type: "blocks", blocks: [{ blockRef: "callout" }] },
    { name: "links", type: "array", fields: [{ name: "url", type: "url" }] },
  ];
  const row = {
    id: "a1",
    blockType: "section",
    title: "Hi",
    inner: [{ id: "b1", blockType: "callout", tone: "info" }],
    links: [{ url: "https://example.com" }],
  };
  const copy = copyRow(row, nested, true, session.schemas);
  expect(copy).toEqual({ blockType: "section", title: "Hi", inner: [{ blockType: "callout", tone: "info" }], links: [{ url: "https://example.com" }] });
  // A copy, not the same objects: editing one row never edits the other.
  expect(row.inner[0].id).toBe("b1");
  expect(copyRow({ n: 1 }, [], false, session.schemas)).toEqual({ n: 1 });
});

test("new rows take defaults, not $user.id", () => {
  const fields: Field[] = [
    { name: "label", type: "text", default: "Read more" },
    { name: "owner", type: "relationship", relationTo: "users", default: "$user.id" },
    { name: "plain", type: "text", default: "$user.id" },
    { type: "row", fields: [{ name: "n", type: "number", default: 3 }] },
  ];
  expect(newRow(fields, session.schemas)).toEqual({ label: "Read more", plain: "$user.id", n: 3 });
  expect(newRow(fields, session.schemas, "cta")).toEqual({ blockType: "cta", label: "Read more", plain: "$user.id", n: 3 });
});

test("a row's title: its type and first text, or that its type is unknown", () => {
  const blocks = [{ slug: "hero", labels: { singular: "Hero" }, fields: [{ name: "heading", type: "text" }] }];
  expect(rowTitle(blocks, { blockType: "hero", heading: " Big " })).toBe("Hero: Big");
  expect(rowTitle(blocks, { blockType: "hero" })).toBe("Hero");
  expect(rowTitle(blocks, { blockType: "gone" })).toBe("Unknown block type “gone”");
});

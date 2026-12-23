import { expect, test } from "vitest";
import type { Field } from "#lib/session.svelte.ts";
import { withoutLocked } from "./locks.ts";

const none = { blocks: [], uploads: [] };

test("a seeded row loses the rows and nodes of locked types, at every depth", () => {
  const fields: Field[] = [
    { name: "inner", type: "blocks", blocks: [{ slug: "ok", fields: [{ name: "deep", type: "blocks", blocks: [{ slug: "bad", fields: [] }, { slug: "ok", fields: [] }] }] }, { slug: "bad", fields: [] }] },
    { name: "meta", type: "group", fields: [{ name: "items", type: "array", fields: [{ name: "kinds", type: "blocks", blocks: [{ slug: "bad", fields: [] }] }] }] },
    {
      name: "body",
      type: "richText",
      blocks: [{ slug: "bad", fields: [] }],
      upload: { collections: { media: { fields: [] } } },
    },
  ];
  const locked = (p: string) => (p === "layout.inner" || p === "layout.inner.deep" || p === "layout.meta.items.kinds" ? { blocks: ["bad"], uploads: [] } : p === "layout.body" ? { blocks: ["bad"], uploads: ["media"] } : none);
  const seeded = {
    inner: [{ blockType: "bad" }, { blockType: "ok", deep: [{ blockType: "bad" }, { blockType: "ok" }] }],
    meta: { items: [{ kinds: [{ blockType: "bad" }] }] },
    body: {
      type: "doc",
      content: [
        { type: "paragraph", content: [{ type: "text", text: "a" }] },
        { type: "block", attrs: { blockType: "bad" } },
        { type: "upload", attrs: { relationTo: "media", value: "x" } },
      ],
    },
  };
  expect(withoutLocked(fields, seeded, "layout", locked, [])).toEqual({
    inner: [{ blockType: "ok", deep: [{ blockType: "ok" }] }],
    meta: { items: [{ kinds: [] }] },
    body: { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "a" }] }] },
  });
  // Nothing locked, nothing changes.
  expect(withoutLocked(fields, seeded, "layout", () => none, [])).toEqual(seeded);
});

// @vitest-environment jsdom
import { render } from "@testing-library/svelte";
import { expect, test } from "vitest";
import { session, type Schema } from "#lib/session.svelte.ts";
import Cell from "./Cell.svelte";

const schema: Schema = {
  slug: "kinds",
  fields: [
    { name: "text", type: "text" },
    { name: "tags", type: "text", hasMany: true },
    { name: "scores", type: "number", hasMany: true },
    { name: "old", type: "richText" },
    { name: "flag", type: "boolean" },
    { name: "count", type: "number" },
    { name: "choice", type: "select", hasMany: true, options: ["one", { label: "Two", value: "two" }] },
    { name: "body", type: "richText" },
    { name: "items", type: "array", fields: [] },
    { name: "data", type: "json" },
    { name: "snippet", type: "code" },
    { name: "topic", type: "relationship", relationTo: "topics" },
    { name: "any", type: "relationship", relationTo: ["topics", "pages"], hasMany: true },
  ],
};
session.schemas = [
  { id: "t", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "topics", fields: [{ name: "name", type: "text" }] } },
];

const doc = {
  id: "0193a5b2-7c1d-7000-8000-000000000001",
  text: "<b>plain</b>",
  tags: ["a", "b"],
  scores: [1000, 2],
  old: "<p>legacy</p>",
  flag: false,
  count: 1234.5,
  choice: ["one", "two"],
  body: { type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text: "Rich" }] }] },
  items: [{}, {}, {}],
  data: { a: 1 },
  snippet: "<p>",
  topic: { id: "x", name: "News" },
  any: [{ relationTo: "topics", value: { id: "y", name: "Tech" } }, { relationTo: "pages", value: "0193a5b2-dead" }],
  status: "scheduled",
};

test("each kind renders as D11 says", () => {
  const text = (column: string) => render(Cell, { schema, column, doc }).container.textContent?.trim();
  expect(text("text")).toBe("<b>plain</b>");
  expect(text("tags")).toBe("a, b");
  expect(text("scores")).toBe("1,000, 2");
  expect(text("old")).toBe("<p>legacy</p>");
  expect(text("flag")).toBe("No");
  expect(text("count")).toBe("1,234.5");
  expect(text("choice")).toBe("one, Two");
  expect(text("body")).toBe("Rich");
  expect(text("items")).toBe("3 rows");
  expect(text("data")).toBe("{…}");
  expect(text("snippet")).toBe("{…}");
  expect(text("topic")).toBe("News");
  // A link the caller can't read stays an id.
  expect(text("any")?.replace(/\s+/g, " ")).toBe("Tech, 0193a5b2-dead");
  expect(text("status")).toBe("Scheduled");
});

test("a file's cell shows its thumbnail, and says while its sizes are being made", () => {
  const files: Schema = { slug: "media", fields: [], upload: { imageSizes: [{ name: "thumbnail" }], adminThumbnail: "thumbnail" } };
  const id = "0193a5b2-7c1d-7000-8000-000000000002";
  const busy = render(Cell, { schema: files, column: "filename", doc: { id, filename: "cat.png", mimeType: "image/png", sizes: { thumbnail: null }, thumbnailURL: "/x.png" } });
  expect(busy.container.textContent).toContain("cat.png");
  expect(busy.container.textContent).toContain("Processing sizes…");
  expect(busy.container.querySelector("img")?.getAttribute("src")).toBe("/x.png");
  busy.unmount();
  const done = render(Cell, { schema: files, column: "filename", doc: { id, filename: "cat.png", mimeType: "image/png", sizes: { thumbnail: { url: "/t.png" } }, thumbnailURL: "/t.png" } });
  expect(done.container.textContent).not.toContain("Processing sizes…");
});

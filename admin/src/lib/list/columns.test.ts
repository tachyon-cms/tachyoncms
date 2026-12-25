import { expect, test } from "vitest";
import type { Schema } from "#lib/session.svelte.ts";
import { columnsFor, optionLabel, plainText, scheduledColumns, sortable } from "./columns.ts";

const fields: Schema["fields"] = [
  { name: "title", type: "text" },
  { name: "body", type: "richText" },
  { name: "tags", type: "select", hasMany: true, options: ["a"] },
  { type: "row", fields: [{ name: "price", type: "number" }] },
  { name: "featured", type: "boolean" },
  { name: "rating", type: "number" },
];

test("columns default with Status only for drafts and not beside a legacy status field", () => {
  expect(columnsFor({ slug: "p", fields })).toEqual(["title", "price", "featured", "updatedAt"]);
  expect(columnsFor({ slug: "p", fields, versions: { drafts: true } })).toEqual(["title", "price", "featured", "status", "updatedAt"]);
  const legacy = [...fields.slice(0, 1), { name: "status", type: "text" }];
  expect(columnsFor({ slug: "p", fields: legacy, versions: { drafts: true } })).toEqual(["title", "status", "updatedAt"]);
  expect(columnsFor({ slug: "p", fields, versions: { drafts: true }, admin: { defaultColumns: ["rating", "id"] } })).toEqual([
    "rating",
    "id",
  ]);
  expect(columnsFor({ slug: "p", fields: [{ name: "body", type: "richText" }] })).toEqual(["updatedAt"]);
});

test("sortable: top-level scalars and the dates", () => {
  const s: Schema = { slug: "p", fields };
  expect(["title", "price", "tags", "body", "updatedAt", "createdAt", "status", "id"].filter((c) => sortable(s, c))).toEqual([
    "title",
    "price",
    "updatedAt",
    "createdAt",
  ]);
  expect(sortable(s, "deletedAt")).toBe(false);
  expect(sortable(s, "deletedAt", "draft")).toBe(false);
  expect(sortable(s, "deletedAt", "trash")).toBe(true);
});

test("the Scheduled tab adds Publishes, and Unpublishes when any row has one", () => {
  const at = "2030-01-01T00:00:00Z";
  expect(scheduledColumns([{ _scheduled: { publishAt: at } }, {}])).toEqual(["_scheduled.publishAt"]);
  expect(scheduledColumns([{ _scheduled: { publishAt: at } }, { _scheduled: { publishAt: at, unpublishAt: at } }])).toEqual([
    "_scheduled.publishAt",
    "_scheduled.unpublishAt",
  ]);
  expect(scheduledColumns([])).toEqual(["_scheduled.publishAt"]);
  const s: Schema = { slug: "p", fields };
  expect(sortable(s, "_publishAt", "scheduled")).toBe(true);
  expect(sortable(s, "_publishAt", "draft")).toBe(false);
  expect(sortable(s, "_publishAt")).toBe(false);
});

test("plainText flattens rich text to its first characters", () => {
  const doc = {
    type: "doc",
    content: [
      { type: "heading", content: [{ type: "text", text: "Hello" }] },
      { type: "paragraph", content: [{ type: "text", text: "big " }, { type: "text", text: "world", marks: [{ type: "bold" }] }] },
    ],
  };
  expect(plainText(doc, 80)).toBe("Hello big world");
  expect(plainText(doc, 8)).toBe("Hello bi…");
  expect(plainText(null, 80)).toBe("");
  // Rich text stored as a string before the JSON format.
  expect(plainText("Old <b>text</b>", 80)).toBe("Old <b>text</b>");
  expect(plainText({ type: "paragraph", content: [{ type: "text", text: "  a \n b " }] }, 80)).toBe("a b");
});

test("a choice reads as its option's label, else as stored", () => {
  const f = { name: "stage", type: "select", options: ["draft", { label: "In review", value: "in_review" }, { value: "done" }] };
  expect(optionLabel(f, "in_review")).toBe("In review");
  expect(optionLabel(f, "draft")).toBe("draft");
  expect(optionLabel(f, "done")).toBe("done");
  expect(optionLabel(f, "gone")).toBe("gone");
});

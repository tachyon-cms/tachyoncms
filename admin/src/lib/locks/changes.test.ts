import { expect, test } from "vitest";
import { createForm } from "#lib/form/form.svelte.ts";
import { type Field, type SchemaEntry, session } from "#lib/session.svelte.ts";
import { changedText } from "./changes.ts";

const fields: Field[] = [
  { name: "title", type: "text" },
  { type: "row", fields: [{ name: "summary", type: "textarea" }] },
  { name: "body", label: "Body", type: "richText" },
  { name: "tags", type: "array", fields: [{ name: "tag", type: "text" }] },
];
const entry: SchemaEntry = { id: "pages", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "pages", fields } };
const para = (text: string) => ({ type: "doc", content: [{ type: "paragraph", content: [{ type: "text", text }] }] });

test("changedText lists dirty top-level fields only", () => {
  const form = createForm(entry, { id: "a1", title: "Winter", summary: "Cold", body: para("Old words"), tags: [], updatedAt: "2026-12-01T00:00:00.000Z" }, "edit", () => session.schemas);
  form.values.title = "Spring";
  form.values.body = para("New words");
  expect(changedText(form, fields)).toBe("Title: Spring\nBody: New words");
  form.values.tags = [{ tag: "sale" }];
  expect(changedText(form, fields).split("\n").at(-1)).toMatch(/^Tags: \[\{.*"tag":"sale".*\}\]$/);
  form.values.tags = null;
  expect(changedText(form, fields).split("\n").at(-1)).toBe("Tags:");
});

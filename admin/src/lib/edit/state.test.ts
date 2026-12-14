import { expect, test } from "vitest";
import type { Schema } from "#lib/session.svelte.ts";
import { accessPath, buttons, publishState, type Button, type PublishState } from "./state.ts";

const schema: Schema = { slug: "posts", versions: { drafts: true }, fields: [{ name: "title", type: "text" }] } as Schema;
const legacy: Schema = { ...schema, fields: [...schema.fields, { name: "status", type: "select", options: ["a"] }] } as Schema;
const none = { publishAt: null, unpublishAt: null };

test("states from the read, the diff and the schedule", () => {
  expect(publishState(null, null, schema)).toBe("new");
  expect(publishState({ status: "draft" }, null, schema)).toBe("draft");
  expect(publishState({ status: "published" }, { changes: [] }, schema)).toBe("published");
  expect(publishState({ status: "published" }, null, schema)).toBe("published");
  expect(publishState({ status: "published" }, { changes: [{ path: "title" }] }, schema)).toBe("changed");
  // A pending publish says it, before a read catches up and for a live document. A live one
  // still reads Published in the box (its `live`), beside the time and Publish now.
  const soon = { publishAt: "2030-01-01T00:00:00Z", unpublishAt: null };
  expect(publishState({ status: "draft" }, null, schema, soon)).toBe("scheduled");
  expect(publishState({ status: "published" }, null, schema, soon)).toBe("scheduled");
  expect(publishState({ status: "published" }, { changes: [] }, schema, none)).toBe("published");
  // The read says it while the schedule is unknown; a known one, cancelled since, wins.
  expect(publishState({ status: "scheduled" }, null, schema)).toBe("scheduled");
  expect(publishState({ status: "scheduled" }, null, schema, none)).toBe("draft");
});

test("legacy status field reads publishedAt", () => {
  // The field's own value sits under `status`, so only `publishedAt` tells (R28).
  expect(publishState({ status: "published", publishedAt: null }, null, legacy)).toBe("draft");
  expect(publishState({ status: "a", publishedAt: "2026-12-01T00:00:00Z" }, { changes: [{}] }, legacy)).toBe("published");
  expect(publishState({ status: "a" }, null, legacy, { publishAt: "2030-01-01T00:00:00Z", unpublishAt: null })).toBe("draft");
});

// D15's table: each state, with and without `publish`, and with a future time picked.
const D15_TABLE: [PublishState, { publish: boolean; future?: boolean }, Button[]][] = [
  ["new", { publish: true }, ["saveDraft", "publish"]],
  ["draft", { publish: true }, ["saveDraft", "publish"]],
  ["draft", { publish: true, future: true }, ["saveDraft", "schedule"]],
  ["published", { publish: true }, ["saveDraft", "unpublish", "update"]],
  ["changed", { publish: true }, ["saveDraft", "unpublish", "publishChanges"]],
  ["scheduled", { publish: true }, ["saveDraft", "publishNow"]],
  ["scheduled", { publish: true, future: true }, ["saveDraft", "schedule"]],
  ["new", { publish: false }, ["saveDraft"]],
  ["draft", { publish: false }, ["saveDraft"]],
  ["published", { publish: false }, ["saveDraft"]],
  ["changed", { publish: false }, ["saveDraft"]],
  ["scheduled", { publish: false }, ["saveDraft"]],
];

test.each(D15_TABLE)("%s with %o gives %o", (state, access, expected) => {
  expect(buttons(state, access)).toEqual(expected);
});

test("a scheduled republish of a published document keeps Unpublish", () => {
  expect(buttons("scheduled", { publish: true, live: true })).toEqual(["saveDraft", "unpublish", "publishNow"]);
  expect(buttons("scheduled", { publish: true, live: true, future: true })).toEqual(["saveDraft", "unpublish", "schedule"]);
  expect(buttons("scheduled", { publish: false, live: true })).toEqual(["saveDraft"]);
});

test("a field's access is answered by its path without row indices, a rich text node's by its field's", () => {
  expect(accessPath("title")).toBe("title");
  expect(accessPath("links.2.label")).toBe("links.label");
  expect(accessPath("body.content.3.attrs.fields.caption")).toBe("body.caption");
  expect(accessPath("body.content.1.content.0.attrs.fields.items.2.text")).toBe("body.items.text");
  expect(accessPath("rows.0.text.content.2.attrs.fields.label")).toBe("rows.text.label");
});

import { expect, test, vi } from "vitest";
import { createForm } from "#lib/form/form.svelte.ts";
import { type SchemaEntry, session } from "#lib/session.svelte.ts";
import { onStale } from "./stale.ts";

const entry: SchemaEntry = {
  id: "posts",
  schemaVersion: 1,
  schema: { slug: "posts", fields: [{ name: "title", type: "text" }, { name: "body", type: "textarea" }] },
  builtin: false,
  dataOnly: [],
};
const ID = "0193a5b2-7c1d-7000-8000-00000000000a";
const T0 = "2026-12-05T10:00:00.000Z";
const T1 = "2026-12-05T10:05:00.000Z";
const open = () => {
  const form = createForm(entry, { id: ID, title: "Hi", body: "x", updatedAt: T0 }, "edit", () => session.schemas);
  form.values.title = "mine";
  return form;
};

test("stale with equal values retries silently once", async () => {
  const form = open();
  const ask = vi.fn();
  const retry = vi.fn(async () => "saved");
  const got = await onStale(form, async () => ({ id: ID, title: "Hi", body: "x", updatedAt: T1 }), retry, ask);
  expect(got).toMatchObject({ outcome: "retried", value: "saved" });
  expect(ask).not.toHaveBeenCalled();
  expect(retry).toHaveBeenCalledOnce();
  expect(form.updatedAt).toBe(T1);
});

test("stale with different values opens the dialog listing labels", async () => {
  const form = open();
  const ask = vi.fn(async () => "keep" as const);
  const retry = vi.fn();
  const got = await onStale(form, async () => ({ id: ID, title: "Theirs", body: "x", updatedAt: T1 }), retry, ask);
  // Both changed Title: saving mine replaces theirs, which the dialog must say.
  expect(ask).toHaveBeenCalledWith({ theirs: [], both: ["Title"] }, expect.objectContaining({ title: "Theirs" }));
  expect(got.outcome).toBe("kept");
  expect(retry).not.toHaveBeenCalled();
  // Kept: the typing stays, on the old time, so nothing overwrites theirs unseen.
  expect([form.values.title, form.updatedAt, form.dirty]).toEqual(["mine", T0, true]);
});

test("save mine anyway sends again on the refetched time", async () => {
  const form = open();
  const retry = vi.fn(async () => form.updatedAt);
  const got = await onStale(form, async () => ({ id: ID, title: "Theirs", body: "x", updatedAt: T1 }), retry, async () => "mine");
  expect(got).toMatchObject({ outcome: "mine", value: T1 });
});

test("reload hands back the stored document", async () => {
  const form = open();
  const doc = { id: ID, title: "Theirs", body: "x", updatedAt: T1 };
  const got = await onStale(form, async () => doc, vi.fn(), async () => "reload");
  expect(got).toEqual({ outcome: "reloaded", doc });
});

test("fields only they changed are told apart from fields both changed", async () => {
  const form = open();
  const ask = vi.fn(async () => "keep" as const);
  await onStale(form, async () => ({ id: ID, title: "Theirs", body: "y", updatedAt: T1 }), vi.fn(), ask);
  expect(ask).toHaveBeenCalledWith({ theirs: ["Body"], both: ["Title"] }, expect.anything());
});

const grouped: SchemaEntry = {
  ...entry,
  schema: {
    slug: "posts",
    fields: [
      { name: "title", type: "text" },
      { name: "seo", label: "SEO", type: "group", fields: [{ name: "title", type: "text" }, { name: "description", type: "text" }] },
      { type: "tabs", tabs: [{ name: "meta", label: "Meta", fields: [{ name: "code", type: "text" }, { name: "note", type: "text" }] }] },
      { name: "tags", type: "json" },
    ],
  },
};
const base = { id: ID, title: "Hi", seo: { title: "a", description: "b" }, meta: { code: "c", note: "d" }, tags: { a: 1, b: 2 }, updatedAt: T0 };

test("in a group or named tab only a leaf both changed counts as both; a whole value counts whole", async () => {
  const form = createForm(grouped, base, "edit", () => session.schemas);
  form.values.seo = { title: "a", description: "mine" };
  form.values.meta = { code: "mine", note: "d" };
  form.values.tags = { a: 9, b: 2 };
  const ask = vi.fn(async () => "keep" as const);
  const theirs = { ...base, seo: { title: "theirs", description: "b" }, meta: { code: "theirs", note: "d" }, tags: { a: 1, b: 7 }, updatedAt: T1 };
  await onStale(form, async () => theirs, vi.fn(), ask);
  expect(ask).toHaveBeenCalledWith({ theirs: ["SEO › Title"], both: ["Meta › Code", "Tags"] }, expect.anything());
});

// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session, type SchemaEntry } from "#lib/session.svelte.ts";
import ReadOnlyDoc from "./ReadOnlyDoc.svelte";

const entry: SchemaEntry = {
  id: "posts",
  schemaVersion: 1,
  builtin: false,
  dataOnly: [],
  schema: {
    slug: "posts",
    labels: { singular: "Post", plural: "Posts" },
    admin: { useAsTitle: "title" },
    fields: [
      { name: "title", type: "text" },
      { name: "body", type: "textarea" },
      { name: "kind", type: "select", options: ["news", "offer"] },
      { name: "seo", type: "group", fields: [{ name: "metaTitle", type: "text" }] },
      { name: "items", type: "array", fields: [{ name: "label", type: "text" }] },
      { name: "featured", type: "checkbox", admin: { position: "sidebar" } },
      { name: "secret", type: "text" },
    ],
  },
};
const read = { read: true, create: true, update: true };

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  session.schemas = [entry];
  session.access = {
    collections: {
      posts: {
        read: true,
        update: true,
        fields: { title: read, body: read, kind: read, seo: read, "seo.metaTitle": read, items: read, "items.label": read, featured: read, secret: { read: false } },
      } as never,
    },
    globals: {},
    schemas: false,
    users: false,
  };
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  session.access = null;
});

test("ReadOnlyDoc draws every field read only and sends nothing", async () => {
  const data = { id: "a1", title: "Spring sale", body: "Ten percent off.", kind: "offer", seo: { metaTitle: "Sale" }, items: [{ label: "Hats" }], featured: true };
  const { container } = render(ReadOnlyDoc, { entry, data });
  expect(((await screen.findByRole("textbox", { name: "Title" })) as HTMLInputElement).value).toBe("Spring sale");
  expect((screen.getByRole("textbox", { name: "Meta title" }) as HTMLInputElement).value).toBe("Sale");
  expect(screen.getByDisplayValue("Hats")).toBeTruthy();
  // A field the caller may not read isn't drawn, even empty.
  expect(screen.queryByRole("textbox", { name: "Secret" })).toBeNull();
  const controls = [...container.querySelectorAll<HTMLInputElement>("input, textarea, select")];
  expect(controls.length).toBeGreaterThan(4);
  // A checkbox has no readonly attribute: the editors mark it aria-readonly and refuse the change.
  for (const c of controls) expect(c.disabled || c.readOnly || c.getAttribute("aria-readonly") === "true", c.id || c.name).toBe(true);
  // No Add row, no Remove, no Save: nothing here changes the document.
  for (const b of container.querySelectorAll("button")) expect(/add|remove|delete|save/i.test(b.textContent ?? ""), b.textContent ?? "").toBe(false);
  expect(fetch).not.toHaveBeenCalled();
});

import { expect, test } from "vitest";
import type { Access, Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import { eachLimited, typeRows } from "./types-list.ts";

const entry = (schema: Partial<Schema> & { slug: string }, builtin = false, more: Partial<SchemaEntry> = {}): SchemaEntry => ({
  id: schema.slug,
  schemaVersion: 1,
  schema: { fields: [], ...schema },
  builtin,
  dataOnly: [],
  ...more,
});
const all = (...slugs: string[]) => Object.fromEntries(slugs.map((s) => [s, { read: true }]));
const text = (name: string): Field => ({ name, type: "text" });
const uses = (...refs: string[]): Field => ({ name: "layout", type: "blocks", blocks: refs.map((blockRef) => ({ blockRef })) });

const access: Access = {
  collections: all("posts", "media", "pages", "redirects", "zines", "users", "folders"),
  globals: all("site", "footer"),
  schemas: true,
  users: true,
};

test("rows follow the sidebar, then hidden types, then blocks A-Z, then users; folders is left out", () => {
  const schemas = [
    entry({ slug: "cta", kind: "block", labels: { singular: "Call to action" }, fields: [text("a"), text("b")] }),
    entry({ slug: "banner", kind: "block" }),
    entry({ slug: "folders" }, true),
    entry({ slug: "footer", kind: "global" }),
    entry({ slug: "media", upload: {}, fields: [text("alt")] }),
    entry({ slug: "pages" }),
    entry({ slug: "posts", fields: [text("title"), uses("cta")] }),
    entry({ slug: "site", kind: "global", admin: { group: "Settings" } }),
    entry({ slug: "users" }, true),
  ];
  const rows = typeRows(schemas, access);
  expect(rows.map((r) => r.slug)).toEqual(["pages", "posts", "media", "footer", "site", "banner", "cta", "users"]);
  expect(rows.find((r) => r.slug === "media")).toEqual({ slug: "media", name: "Media", what: "Files", fields: 1, items: null });
  expect(rows.find((r) => r.slug === "posts")?.what).toBe("Content (many items)");
  expect(rows.find((r) => r.slug === "site")?.what).toBe("Settings (one page)");
  expect(rows.find((r) => r.slug === "cta")).toEqual({ slug: "cta", name: "Call to action", what: "Block (used in 1)", fields: 2, items: null, usedIn: 1 });
  expect(rows.find((r) => r.slug === "users")?.what).toBe("Built in");
});

test("a hidden collection is still listed", () => {
  const schemas = [
    entry({ slug: "zines", admin: { hidden: true } }),
    entry({ slug: "posts" }),
    entry({ slug: "redirects", admin: { hidden: true } }),
    entry({ slug: "footer", kind: "global", admin: { hidden: true } }),
  ];
  expect(typeRows(schemas, access).map((r) => r.slug)).toEqual(["posts", "footer", "redirects", "zines"]);
});

test("a block row counts the schemas naming it", () => {
  const schemas = [
    entry({ slug: "cta", kind: "block" }),
    entry({ slug: "posts", fields: [uses("cta", "cta")] }),
    entry({ slug: "pages", fields: [{ name: "g", type: "group", fields: [uses("cta")] }] }),
    entry({ slug: "media", fields: [text("x")] }),
  ];
  expect(typeRows(schemas, access).find((r) => r.slug === "cta")?.what).toBe("Block (used in 2)");
});

test("a pending job marks its row", () => {
  const pendingJob = { id: "j1", kind: "schema_change", state: "running" as const, runAt: "2026-12-07T10:42:00Z" };
  const rows = typeRows([entry({ slug: "posts" }, false, { pendingJob }), entry({ slug: "pages" })], access);
  expect(rows.find((r) => r.slug === "posts")?.pending).toEqual({ id: "j1", runAt: "2026-12-07T10:42:00Z" });
  expect(rows.find((r) => r.slug === "pages")?.pending).toBeUndefined();
});

test("counts run at most 8 at once", async () => {
  let now = 0;
  let max = 0;
  const done: number[] = [];
  await eachLimited([...Array(12).keys()], 8, async (i) => {
    max = Math.max(max, ++now);
    await new Promise((r) => setTimeout(r, 5));
    now--;
    done.push(i);
  });
  expect(max).toBe(8);
  expect(done.sort((a, b) => a - b)).toEqual([...Array(12).keys()]);
});

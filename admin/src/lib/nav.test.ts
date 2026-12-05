import { expect, test } from "vitest";
import { adminHref, docHref, navItems } from "./nav.ts";
import type { Access, Schema, SchemaEntry } from "./session.svelte.ts";

const entry = (schema: Partial<Schema> & { slug: string }, builtin = false): SchemaEntry => ({
  id: schema.slug,
  schemaVersion: 1,
  schema: { fields: [], ...schema },
  builtin,
  dataOnly: [],
});
const readable = (...slugs: string[]) => Object.fromEntries(slugs.map((s) => [s, { read: true }]));

test("navItems orders ungrouped, Media, named groups A-Z, Settings", () => {
  const schemas = [
    entry({ slug: "posts" }),
    entry({ slug: "site", kind: "global" }),
    entry({ slug: "products", admin: { group: "Shop" } }),
    entry({ slug: "media", upload: {} }),
    entry({ slug: "pages" }),
    entry({ slug: "authors", admin: { group: "Blog" } }),
    entry({ slug: "orders", admin: { group: "Shop" } }),
    entry({ slug: "menu", kind: "global", labels: { singular: "Navigation", plural: "Navigation" } }),
    entry({ slug: "footer", kind: "global", admin: { group: "Blog" } }),
  ];
  const access: Access = {
    collections: readable("posts", "products", "media", "pages", "authors", "orders"),
    globals: readable("site", "menu", "footer"),
    schemas: false,
    users: false,
  };
  expect(navItems(schemas, access)).toEqual([
    { href: "/admin/collections/posts/", label: "Posts", icon: "collection", group: null },
    { href: "/admin/collections/pages/", label: "Pages", icon: "collection", group: null },
    { href: "/admin/collections/media/", label: "Media", icon: "media", group: "Media" },
    { href: "/admin/collections/authors/", label: "Authors", icon: "collection", group: "Blog" },
    { href: "/admin/globals/footer/", label: "Footer", icon: "settings", group: "Blog" },
    { href: "/admin/collections/orders/", label: "Orders", icon: "collection", group: "Shop" },
    { href: "/admin/collections/products/", label: "Products", icon: "collection", group: "Shop" },
    { href: "/admin/globals/site/", label: "Site", icon: "settings", group: "Settings" },
    { href: "/admin/globals/menu/", label: "Navigation", icon: "settings", group: "Settings" },
  ]);
});

test("a group named Media or Settings joins that built-in section", () => {
  const schemas = [
    entry({ slug: "media", upload: {} }),
    entry({ slug: "authors", admin: { group: "Blog" } }),
    entry({ slug: "videos", admin: { group: "Media" } }),
    entry({ slug: "site", kind: "global" }),
    entry({ slug: "seo", admin: { group: "Settings" } }),
  ];
  const access: Access = {
    collections: readable("media", "authors", "videos", "seo"),
    globals: readable("site"),
    schemas: false,
    users: false,
  };
  expect(navItems(schemas, access).map((i) => `${i.group}: ${i.label}`)).toEqual([
    "Media: Media",
    "Media: Videos",
    "Blog: Authors",
    "Settings: Site",
    "Settings: Seo",
  ]);
});

test("hidden, blocks, builtin and unreadable are left out", () => {
  const schemas = [
    entry({ slug: "posts" }),
    entry({ slug: "drafts", admin: { hidden: true } }),
    entry({ slug: "callout", kind: "block" }),
    entry({ slug: "users" }, true),
    entry({ slug: "folders" }, true),
    entry({ slug: "secrets" }),
    entry({ slug: "site", kind: "global", admin: { hidden: true } }),
  ];
  const access: Access = {
    collections: readable("posts", "drafts", "callout", "users", "folders"),
    globals: readable("site"),
    schemas: true,
    users: true,
  };
  expect(navItems(schemas, access).map((i) => i.href)).toEqual(["/admin/collections/posts/"]);
  expect(navItems(schemas, null)).toEqual([]);
});

test("adminHref keeps each segment inside one segment", () => {
  expect(adminHref("collections", "posts", "new")).toBe("/admin/collections/posts/new/");
  expect(adminHref("collections", "a/b", "x?y=1#z")).toBe("/admin/collections/a%2Fb/x%3Fy%3D1%23z/");
  for (const bad of ["..", ".", ""]) expect(() => adminHref("collections", bad)).toThrow("not a path segment");
});

test("docHref keeps the id inside one segment", () => {
  expect(docHref("posts", "0193a5b2")).toBe("/admin/collections/posts/0193a5b2/");
  expect(docHref("a/b", "x?y")).toBe("/admin/collections/a%2Fb/x%3Fy/");
  for (const bad of ["..", "."]) expect(() => docHref("posts", bad)).toThrow("not a document id");
});

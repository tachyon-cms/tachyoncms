import { expect, test } from "vitest";
import { navItems } from "./nav.ts";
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

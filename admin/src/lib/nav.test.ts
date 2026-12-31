import { expect, test } from "vitest";
import { accountHref, builderHref, docHref, globalHref, historyHref, jobsHref, navItems, newTypeHref, rolesHref, trashedHref, trashHref, typesHref, usersHref } from "./nav.ts";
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
  // The users collection is no collection item; Users is its own (U1).
  expect(navItems(schemas, access).map((i) => i.href)).toEqual([
    "/admin/collections/posts/",
    "/admin/settings/roles/",
    "/admin/tools/jobs/",
    "/admin/collections/users/",
    "/admin/content-types/",
  ]);
  expect(navItems(schemas, null)).toEqual([]);
});

test("globalHref keeps the slug one segment", () => {
  expect(globalHref("site")).toBe("/admin/globals/site/");
  expect(globalHref("a/b?c")).toBe("/admin/globals/a%2Fb%3Fc/");
  for (const bad of ["..", "."]) expect(() => globalHref(bad)).toThrow("not a global");
});

test("docHref keeps the id inside one segment", () => {
  expect(docHref("posts", "0193a5b2")).toBe("/admin/collections/posts/0193a5b2/");
  expect(docHref("a/b", "x?y")).toBe("/admin/collections/a%2Fb/x%3Fy/");
  for (const bad of ["..", "."]) expect(() => docHref("posts", bad)).toThrow("not a document id");
});

test("Content types is last, in a section of its own, for schemas holders", () => {
  const schemas = [entry({ slug: "posts" }), entry({ slug: "site", kind: "global" })];
  const access: Access = { collections: readable("posts"), globals: readable("site"), schemas: true, users: false };
  expect(navItems(schemas, access).at(-1)).toEqual({ href: "/admin/content-types/", label: "Content types", icon: "blocks", group: "" });
  const items = navItems(schemas, { ...access, schemas: false });
  expect(items.map((i) => i.label)).toEqual(["Posts", "Site"]);
});

test("builderHref puts the builder under edit/", () => {
  expect(typesHref()).toBe("/admin/content-types/");
  expect(builderHref("new")).toBe("/admin/content-types/edit/new/");
  expect(builderHref("posts", { tab: "fields" })).toBe("/admin/content-types/edit/posts/?tab=fields");
  expect(builderHref("a/b", { tab: "settings", field: "seo.metaTitle" })).toBe(
    "/admin/content-types/edit/a%2Fb/?tab=settings&field=seo.metaTitle",
  );
  for (const bad of ["..", "."]) expect(() => builderHref(bad)).toThrow("not a content type");
  expect(newTypeHref("block")).toBe("/admin/content-types/new/?kind=block");
});

test("accountHref is Your account's Profile tab", () => {
  expect(accountHref()).toBe("/admin/account/");
  expect(accountHref("security")).toBe("/admin/account/security/");
});

test("Users joins the last section above Content types for user managers", () => {
  const schemas = [entry({ slug: "posts" }), entry({ slug: "users" }, true), entry({ slug: "site", kind: "global" })];
  const access: Access = { collections: readable("posts", "users"), globals: readable("site"), schemas: true, users: true };
  expect(usersHref()).toBe("/admin/collections/users/");
  expect(navItems(schemas, access).slice(-2)).toEqual([
    { href: "/admin/collections/users/", label: "Users", icon: "users", group: "" },
    { href: "/admin/content-types/", label: "Content types", icon: "blocks", group: "" },
  ]);
  // Without Schemas, Users is the section on its own; without the users ability, it's gone,
  // though the users collection itself is readable to anyone signed in.
  expect(navItems(schemas, { ...access, schemas: false }).at(-1)).toEqual({ href: "/admin/collections/users/", label: "Users", icon: "users", group: "" });
  expect(navItems(schemas, { ...access, users: false }).map((i) => i.label)).toEqual(["Posts", "Site", "Content types"]);
});

test("Roles follows the globals in Settings for user managers", () => {
  const schemas = [entry({ slug: "posts" }), entry({ slug: "site", kind: "global" }), entry({ slug: "menu", kind: "global" })];
  const access: Access = { collections: readable("posts"), globals: readable("site", "menu"), schemas: false, users: true };
  expect(rolesHref()).toBe("/admin/settings/roles/");
  expect(navItems(schemas, access).map((i) => `${i.group}: ${i.label}`)).toEqual(["null: Posts", "Settings: Site", "Settings: Menu", "Settings: Roles", "Tools: Jobs", ": Users"]);
  expect(navItems(schemas, access).find((i) => i.label === "Roles")).toEqual({ href: "/admin/settings/roles/", label: "Roles", icon: "key", group: "Settings" });
  // With no globals it's Settings on its own; without the users ability, it's gone.
  expect(navItems([], access)).toContainEqual({ href: "/admin/settings/roles/", label: "Roles", icon: "key", group: "Settings" });
  expect(navItems(schemas, { ...access, users: false }).map((i) => i.label)).toEqual(["Posts", "Site", "Menu"]);
});

test("the trash href", () => expect(trashHref("posts")).toBe("/admin/collections/posts/?status=trash"));

test("trashedHref keeps the id inside one segment", () => {
  expect(trashedHref("posts", "a1")).toBe("/admin/collections/posts/trash/a1/");
  expect(trashedHref("a/b", "x?y")).toBe("/admin/collections/a%2Fb/trash/x%3Fy/");
  for (const bad of ["..", "."]) expect(() => trashedHref("posts", bad)).toThrow("not a document id");
});

test("historyHref names a document's history, or a global's without an id", () => {
  expect(historyHref("posts", "a1")).toBe("/admin/collections/posts/a1/history/");
  expect(historyHref("a/b", "x?y")).toBe("/admin/collections/a%2Fb/x%3Fy/history/");
  expect(historyHref("site")).toBe("/admin/globals/site/history/");
  for (const bad of ["..", "."]) expect(() => historyHref("posts", bad)).toThrow("not a document id");
  expect(() => historyHref("..")).toThrow("not a global");
});

test("Tools › Jobs shows only to whoever manages users", () => {
  const schemas = [entry({ slug: "posts" }), entry({ slug: "site", kind: "global" })];
  const access: Access = { collections: readable("posts"), globals: readable("site"), schemas: true, users: true };
  expect(jobsHref()).toBe("/admin/tools/jobs/");
  expect(jobsHref("failed")).toBe("/admin/tools/jobs/?state=failed");
  // Its own section after Settings, before the last one.
  expect(navItems(schemas, access).map((i) => `${i.group}: ${i.label}`)).toEqual(["null: Posts", "Settings: Site", "Settings: Roles", "Tools: Jobs", ": Users", ": Content types"]);
  expect(navItems(schemas, access).find((i) => i.label === "Jobs")).toEqual({ href: "/admin/tools/jobs/", label: "Jobs", icon: "clock", group: "Tools" });
  // A Schemas holder who can't manage users doesn't see it.
  expect(navItems(schemas, { ...access, users: false }).map((i) => i.label)).toEqual(["Posts", "Site", "Content types"]);
  // A group named Tools joins that section, so its heading shows once.
  const logs = [...schemas, entry({ slug: "logs", admin: { group: "Tools" } })];
  expect(navItems(logs, { ...access, collections: readable("posts", "logs") }).map((i) => `${i.group}: ${i.label}`)).toEqual([
    "null: Posts",
    "Settings: Site",
    "Settings: Roles",
    "Tools: Logs",
    "Tools: Jobs",
    ": Users",
    ": Content types",
  ]);
});

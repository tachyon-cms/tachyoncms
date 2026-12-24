import { expect, test, vi } from "vitest";
import { addText } from "#lib/i18n/t.ts";
import type { SchemaEntry } from "#lib/session.svelte.ts";
import fixture from "./fixtures/abilities-cover.json";
import namedRoles from "./fixtures/named-roles.json";
import roleChecks from "./fixtures/role-checks.json";
import { abilityWords, adminCount, checkRole, covers, deriveSlug, grantable, inReach, roleWords, rolesText, rulesNaming, type Abilities, type Role } from "./roles.ts";

vi.mock("#lib/i18n/t.ts", async (actual) => {
  const real = await actual<typeof import("#lib/i18n/t.ts")>();
  return { ...real, addText: vi.fn(real.addText) };
});

const all = fixture.abilities as Abilities[];
const ab = (content: Abilities["content"], schemas = false, users = false): Abilities => ({ content, schemas, users });
const role = (slug: string, abilities: Abilities, builtin = false): Role => ({ slug, name: slug, builtin, abilities });

test("a failed text load is tried again on the next call", async () => {
  vi.mocked(addText).mockImplementationOnce(() => {
    throw new Error("chunk gone");
  });
  await expect(rolesText()).rejects.toThrow("chunk gone");
  await expect(rolesText()).resolves.toBeUndefined();
  expect(addText).toHaveBeenCalledTimes(2);
  await rolesText(); // cached once it worked
  expect(addText).toHaveBeenCalledTimes(2);
});

test("covers agrees with the server on every pair", () => {
  expect(all).toHaveLength(12);
  for (const [i, a] of all.entries()) for (const [j, b] of all.entries()) expect(covers(a, b), `${i} covers ${j}`).toBe(fixture.covers[i]![j]);
});

test("an Admin may grant anything; a manager only what they cover, never admin", () => {
  const admin = { role: "admin", abilities: ab("all", true, true) };
  const manager = { role: "lead", abilities: ab("own", false, true) };
  const adminRole = role("admin", ab("all", true, true), true);
  const author = role("author", ab("own"), true);
  const editor = role("editor", ab("all"), true);
  for (const r of [adminRole, author, editor]) expect(grantable(admin, r)).toBe(true);
  expect(grantable(manager, author)).toBe(true);
  expect(grantable(manager, role("lead", ab("own", false, true)))).toBe(true);
  expect(grantable(manager, editor)).toBe(false);
  expect(grantable(manager, role("builder", ab("read", true)))).toBe(false);
  // Even a manager whose abilities match an Admin's can't hand out admin itself.
  expect(grantable({ role: "chief", abilities: ab("all", true, true) }, adminRole)).toBe(false);
  // The same rule decides reach; a role the list doesn't know is left to the server.
  expect(inReach(manager, author)).toBe(true);
  expect(inReach(manager, adminRole)).toBe(false);
  expect(inReach(manager, editor)).toBe(false);
  expect(inReach(manager, undefined)).toBe(true);
});

test("the admin count is the admin role's holders", () => {
  expect(adminCount([{ ...role("admin", ab("all", true, true), true), holders: 2 }, { ...role("viewer", ab("read"), true), holders: 5 }])).toBe(2);
  expect(adminCount([role("admin", ab("all", true, true), true)])).toBeUndefined();
  expect(adminCount([])).toBeUndefined();
});

test("ability words for all twelve combinations", async () => {
  await rolesText();
  const words = all.map(abilityWords);
  expect(new Set(words).size).toBe(12);
  for (const w of words) {
    expect(w).not.toMatch(/[{}]|roles\./);
    expect(w.length).toBeGreaterThan(0);
  }
  expect(abilityWords(ab("read"))).toBe("Reads content; can't change anything");
  expect(abilityWords(ab("own", false, true))).toBe("Writes their own content; can't publish. Manages people.");
});

test("built-in roles take their own words, custom roles their abilities'", async () => {
  await rolesText();
  expect(roleWords(role("admin", ab("all", true, true), true))).toBe("Everything: all content, content types, people");
  expect(roleWords(role("editor", ab("all"), true))).toBe("Writes and publishes any content");
  expect(roleWords(role("author", ab("own"), true))).toBe("Writes their own content; can't publish");
  expect(roleWords(role("viewer", ab("read"), true))).toBe("Reads content; can't change anything");
  expect(roleWords(role("reviewer", ab("all", true, true)))).toBe(abilityWords(ab("all", true, true)));
});

test("slugs derive from names", async () => {
  await rolesText();
  expect(deriveSlug("Reviewer")).toBe("reviewer");
  expect(deriveSlug("Senior editor!")).toBe("senior_editor");
  expect(deriveSlug("2nd shift")).toBe("role_2nd_shift");
  expect(deriveSlug("Ünïcode")).toBe("unicode");
  expect(deriveSlug("  --Night  desk--  ")).toBe("night_desk");
  expect(deriveSlug("")).toBe("");
  const long = deriveSlug("Ab ".repeat(100));
  expect(long.length).toBeLessThanOrEqual(64);
  expect(long).not.toMatch(/_$/);
  for (const name of ["Reviewer", "Senior editor!", "2nd shift", "Ünïcode", "Ab ".repeat(100)]) expect(checkRole(deriveSlug(name), name)).toEqual([]);
});

test("role checks mirror the server's", async () => {
  await rolesText();
  expect(checkRole("reviewer", "Reviewer")).toEqual([]);
  expect(checkRole("a".repeat(64), "A")).toEqual([]);
  for (const slug of ["", "Reviewer", "2nd", "_x", "senior-editor", "a".repeat(65), "rév"]) expect(checkRole(slug, "Name").map((e) => e.path)).toEqual(["slug"]);
  // Rust's trim strips Unicode White_Space, U+0085 included.
  expect(checkRole("reviewer", " \u0085\t")).toEqual([{ path: "name", message: expect.any(String) }]);
  expect(checkRole("", "").map((e) => e.path)).toEqual(["slug", "name"]);
});

const entry = (slug: string, schema: Record<string, unknown>): SchemaEntry =>
  ({ id: slug, schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug, fields: [], ...schema } }) as SchemaEntry;

test("rules naming a role are found in collection and field access", () => {
  const posts = entry("posts", { access: { read: { or: [{ role: ["reviewer"] }] } } });
  const pages = entry("pages", {
    fields: [{ type: "tabs", tabs: [{ name: "seo", fields: [{ type: "row", fields: [{ name: "note", type: "text", access: { update: { and: [true, { role: "night" }] } } }] }] }] }],
  });
  const blocks = entry("home", {
    fields: [{ name: "body", type: "blocks", blocks: [{ slug: "quote", fields: [{ name: "by", type: "text", access: { read: { role: "deep" } } }] }] }],
  });
  const filters = entry("notes", { access: { read: { role: { equals: "x" } }, update: { role: "x", status: "draft" } } });
  const schemas = [filters, posts, pages, blocks];
  expect(rulesNaming(schemas, "reviewer")).toBe(posts);
  expect(rulesNaming(schemas, "night")).toBe(pages);
  expect(rulesNaming(schemas, "deep")).toBe(blocks);
  expect(rulesNaming(schemas, "x")).toBeUndefined();
  expect(rulesNaming([entry("drafts", { access: { publish: { role: "editor_2" }, readDrafts: false } })], "editor_2")?.id).toBe("drafts");
});

test("only the seven rule keys under access are read, as the server's all_rules reads them", () => {
  const odd = entry("odd", { access: { note: { role: "ghost" }, read: true } });
  expect(rulesNaming([odd], "ghost")).toBeUndefined();
  const seven = ["read", "create", "update", "delete", "readDrafts", "readVersions", "publish"].map((k) => entry(k, { access: { [k]: { role: "seen" } } }));
  for (const e of seven) expect(rulesNaming([e], "seen")).toBe(e);
});

test("rulesNaming agrees with the server's named_roles on the shared fixture", () => {
  // Every string in every schema is asked of every row, so a row that drops a name still fails.
  const roles = [...new Set(namedRoles.flatMap((f) => JSON.stringify(f.schema).match(/"[^"]*"/g)!.map((q) => JSON.parse(q) as string)))];
  for (const f of namedRoles) {
    const e = entry(f.schema.slug, f.schema);
    expect(roles.filter((r) => rulesNaming([e], r)).sort(), f.name).toEqual([...f.named].sort());
  }
});

test("role checks agree with the server on the shared fixture", async () => {
  await rolesText();
  for (const f of roleChecks) expect(checkRole(f.slug, f.name).map((e) => e.path), JSON.stringify(f)).toEqual(f.errors);
});

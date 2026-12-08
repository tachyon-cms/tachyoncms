import { expect, test } from "vitest";
import type { Field, Schema, SchemaEntry } from "#lib/session.svelte.ts";
import { apiName, blockSlug, namesAt, offered, reservedAt, shortForm, TYPES, typeName, type Place } from "./types.ts";

const entry = (schema: Schema): SchemaEntry => ({ id: schema.slug, schemaVersion: 1, schema, builtin: false, dataOnly: [] });
const posts: Schema = { slug: "posts", fields: [] };
const media: Schema = { slug: "media", fields: [], upload: {} };
const top: Place = { top: true, inList: false, global: false };
const ids = (place: Place, world: SchemaEntry[]) => offered(place, world).map((o) => o.choice.id);

test("apiName camelCases the label's letters and digits", () => {
  expect(apiName("Price (USD)")).toBe("priceUsd");
  expect(apiName("Price (USD)", ["priceUsd"])).toBe("priceUsd2");
  expect(apiName("Price (USD)", ["priceUsd", "priceUsd2"])).toBe("priceUsd3");
  expect(apiName("Meta title")).toBe("metaTitle");
  expect(apiName("ID", reservedAt(posts, posts.fields))).toBe("id2");
});

test("apiName folds accents, falls back, and caps the length", () => {
  expect(apiName("Café au lait")).toBe("cafeAuLait");
  expect(apiName("価格")).toBe("field");
  expect(apiName("価格", [])).toBe("field");
  expect(apiName("価格", ["field"])).toBe("field2");
  expect(apiName("2nd line")).toBe("field2ndLine");
  expect(apiName("")).toBe("field");
  const long = apiName("a".repeat(300));
  expect(long).toHaveLength(64);
  const next = apiName("a".repeat(300), [long]);
  expect(next).toHaveLength(64);
  expect(next).toBe(`${"a".repeat(63)}2`);
  // Every result is an identifier the server takes.
  expect(apiName("Ünïcödé — mixed 42")).toBe("unicodeMixed42");
  for (const label of ["Café au lait", "価格", "2nd line", "a".repeat(300), "!!!", "Ünïcödé — mixed 42"])
    expect(apiName(label)).toMatch(/^[a-zA-Z][a-zA-Z0-9_]{0,63}$/);
});

test("accents and ligatures fold to plain letters, for names and block slugs alike", () => {
  expect(apiName("Crème brûlée")).toBe("cremeBrulee");
  expect(apiName("Résumé")).toBe("resume");
  expect(apiName("São Paulo")).toBe("saoPaulo");
  expect(apiName("Łódź")).toBe("lodz");
  expect(apiName("Œuvre")).toBe("oeuvre");
  expect(apiName("Straße")).toBe("strasse");
  expect(apiName("Ærø")).toBe("aero");
  expect(apiName("Ｐｒｉｃｅ")).toBe("price");
  expect(blockSlug("Crème")).toBe("creme");
  expect(blockSlug("Hero banner")).toBe("hero_banner");
  expect(blockSlug("2 columns")).toBe("block_2_columns");
  expect(blockSlug("価格")).toBe("block");
});

test("reservedAt depends on the level and the collection", () => {
  expect(reservedAt(posts, posts.fields)).toEqual(["id", "createdAt", "updatedAt", "status"]);
  const drafts: Schema = { ...posts, versions: { drafts: true } };
  expect(reservedAt(drafts, drafts.fields)).toContain("publishedAt");
  expect(reservedAt(media, media.fields)).toEqual(expect.arrayContaining(["id", "filename", "mimeType", "sizes", "uploadEdits"]));
  const row: Field = { type: "row", fields: [] };
  const block = { slug: "hero", fields: [row] };
  const group: Field = { name: "seo", type: "group", fields: [] };
  const pages: Schema = { slug: "pages", fields: [{ name: "layout", type: "blocks", blocks: [block] }, group] };
  expect(reservedAt(pages, block.fields)).toEqual(["id", "blockType"]);
  // A row inside a block type is still the block row's level.
  expect(reservedAt(pages, row.fields!)).toEqual(["id", "blockType"]);
  expect(reservedAt(pages, group.fields!)).toEqual([]);
  // A shared block's own fields are a block row's.
  const cta: Schema = { slug: "cta", kind: "block", fields: [] };
  expect(reservedAt(cta, cta.fields)).toEqual(["id", "blockType"]);
  // A block type inside a shared block is a block row too, and a group there isn't.
  const inner = { slug: "card", fields: [] as Field[] };
  const box: Field = { name: "box", type: "group", fields: [] };
  const deck: Schema = { slug: "deck", kind: "block", fields: [{ name: "cards", type: "blocks", blocks: [inner] }, box] };
  expect(reservedAt(deck, inner.fields)).toEqual(["id", "blockType"]);
  expect(reservedAt(deck, box.fields!)).toEqual([]);
  const users: Schema = { slug: "users", fields: [] };
  expect(reservedAt(users, users.fields)).toEqual(expect.arrayContaining(["email", "role", "password"]));
});

test("namesAt lists the names at a data level, through layout", () => {
  const fields: Field[] = [
    { name: "title", type: "text" },
    { type: "row", fields: [{ name: "price", type: "number" }] },
    { type: "tabs", tabs: [{ label: "A", fields: [{ name: "body", type: "text" }] }, { name: "seo", label: "SEO", fields: [{ name: "hidden", type: "text" }] }] },
  ];
  expect(namesAt(fields)).toEqual(["title", "price", "body", "seo"]);
});

test("offered depends on the place", () => {
  const world = [entry(posts), entry(media)];
  expect(ids(top, world)).toEqual(TYPES.map((c) => c.id));
  const nested = ids({ top: false, inList: false, global: false }, world);
  expect(nested).not.toContain("slug");
  expect(nested).toContain("join");
  const inList = ids({ top: false, inList: true, global: false }, world);
  expect(inList).not.toContain("join");
  expect(inList).not.toContain("virtual");
  expect(inList).not.toContain("slug");
  const global = ids({ top: true, inList: false, global: true }, world);
  expect(global).not.toContain("join");
  expect(global).toContain("virtual");
  // Nothing to link to: no Link to other content.
  expect(ids(top, [])).not.toContain("relationship");
  expect(ids(top, [entry({ slug: "site", kind: "global", fields: [] })])).not.toContain("relationship");
});

test("upload is offered only with an upload collection", () => {
  const none = offered(top, [entry(posts)]).find((o) => o.choice.id === "upload");
  expect(none?.reason).toBe("No content type holds files yet. Create one with Files on.");
  const some = offered(top, [entry(posts), entry(media)]).find((o) => o.choice.id === "upload");
  expect(some).toBeDefined();
  expect(some?.reason).toBeUndefined();
});

test("TYPES are in D7's order, and typeName says each in words", () => {
  expect(TYPES.map((c) => c.id)).toEqual(
    "text textarea number boolean date email url slug select radio richText upload relationship group array blocks row collapsible tabs code json point join virtual".split(" "),
  );
  expect(TYPES.map((c) => c.family)).toEqual([...Array(8).fill("basic"), "choices", "choices", ...Array(6).fill("content"), ...Array(3).fill("layout"), ...Array(5).fill("advanced")]);
  expect(typeName({ name: "x", type: "textarea" })).toBe("Paragraph text");
  expect(typeName({ name: "x", type: "checkbox" })).toBe("Yes / No");
  expect(typeName({ name: "x", type: "boolean" })).toBe("Yes / No");
  expect(typeName({ name: "x", type: "text", virtual: "author.name" })).toBe("Value from linked content (virtual)");
  expect(typeName({ name: "x", type: "mystery" })).toBe("mystery");
});

test("shortForm asks for what the server needs", () => {
  const form = (id: string) => shortForm(TYPES.find((c) => c.id === id)!);
  expect(form("text")).toEqual([]);
  expect(form("select")).toEqual(["options"]);
  expect(form("radio")).toEqual(["options"]);
  expect(form("relationship")).toEqual(["relationTo"]);
  expect(form("upload")).toEqual(["relationTo"]);
  expect(form("slug")).toEqual(["from"]);
  expect(form("blocks")).toEqual(["blocks"]);
  expect(form("tabs")).toEqual(["tabs"]);
  expect(form("collapsible")).toEqual(["label"]);
  expect(form("join")).toEqual(["collection", "on"]);
  expect(form("virtual")).toEqual(["virtual"]);
});

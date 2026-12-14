import { expect, test } from "vitest";
import { ApiError } from "#lib/api/errors.ts";
import type { Field, Schema } from "#lib/session.svelte.ts";
import type { Change, Preview } from "./changes.ts";
import { createLine, optionsWhat, refusalLine, reviewOf } from "./review.ts";

const posts = (fields: Field[], more: Partial<Schema> = {}): Schema => ({
  slug: "posts",
  labels: { singular: "Post", plural: "Posts" },
  fields,
  ...more,
});

const baseline = posts([
  { name: "title", type: "text", label: "Title" },
  { name: "excerpt", type: "textarea", label: "Excerpt" },
  { name: "price", type: "number", label: "Price" },
  { name: "rating", type: "text", label: "Rating" },
  { name: "tags", type: "text", label: "Tags" },
  { name: "category", type: "relationship", label: "Category", relationTo: "categories" },
  { name: "author", type: "relationship", label: "Author", relationTo: "users" },
  { name: "seo", type: "group", label: "SEO", fields: [{ name: "metaTitle", type: "text", label: "Meta title" }] },
  {
    name: "layout",
    type: "blocks",
    label: "Layout",
    blocks: [{ slug: "hero", labels: { singular: "Hero" }, fields: [{ name: "heading", type: "text" }] }],
  },
]);

const draft = posts([
  { name: "title", type: "text", label: "Title" },
  { name: "priceUsd", type: "number", label: "Price (USD)" },
  { name: "rating", type: "number", label: "Rating" },
  { name: "tags", type: "text", label: "Tags", hasMany: true },
  { name: "category", type: "relationship", label: "Category", relationTo: "topics" },
  { name: "author", type: "relationship", label: "Author", relationTo: "users" },
  { name: "seo", type: "group", label: "SEO", fields: [{ name: "metaTitle", type: "text", label: "Meta title", maxLength: 60 }] },
  { name: "layout", type: "blocks", label: "Layout", blocks: [] },
  { name: "score", type: "number", label: "Score" },
]);

const preview = (changes: Change[], more: Partial<Preview> = {}): Preview => ({
  diff: { changes },
  documents: 12,
  invalid: 0,
  examples: [],
  duplicates: [],
  needsConfirmation: false,
  cleared: 0,
  indexes: { create: [], drop: [] },
  pruned: 0,
  holdingFiles: 0,
  holding: {},
  ...more,
});

const ctx = { draft, baseline, titles: new Map<string, string>() };
const texts = (lines: { text: string }[]) => lines.map((l) => l.text);

test("removed with values", () => {
  const r = reviewOf(preview([{ type: "removed", path: "excerpt", kind: "textarea" }], { holding: { excerpt: 3 } }), ctx);
  expect(r.touching).toEqual([{ mark: "removed", text: "Excerpt is removed. 3 of 12 posts have one; it's deleted from them." }]);
  expect(r.safe).toEqual([]);
});

test("removed with none", () => {
  const r = reviewOf(preview([{ type: "removed", path: "excerpt", kind: "textarea" }], { holding: { excerpt: 0 } }), ctx);
  expect(texts(r.safe)).toEqual(["Excerpt is removed. None of the 12 posts use it."]);
  expect(r.touching).toEqual([]);
});

test("removed block type", () => {
  const asPages = (s: Schema): Schema => ({ ...s, slug: "pages", labels: { singular: "Page", plural: "Pages" } });
  const pages = { ...ctx, draft: asPages(draft), baseline: asPages(baseline) };
  const r = reviewOf(preview([{ type: "removed", path: "layout.hero", kind: "block" }], { holding: { "layout.hero": 2 } }), pages);
  expect(r.touching).toEqual([
    { mark: "invalid", text: "The Hero block is removed from Layout. 2 pages use it; they won't save until those blocks are taken out." },
  ]);
});

test("renamed", () => {
  const r = reviewOf(preview([{ type: "renamed", from: "price", to: "priceUsd" }]), ctx);
  expect(r.touching).toEqual([{ mark: "renamed", text: "Price is renamed to Price (USD). What's in it moves with it." }]);
});

test("typeChanged to another kind", () => {
  const r = reviewOf(preview([{ type: "typeChanged", path: "rating", from: "text", to: "number" }], { holding: { rating: 3 } }), ctx);
  expect(r.touching).toEqual([
    { mark: "invalid", text: "Rating becomes Number. 3 posts have a value that doesn't fit; they save again once it's fixed." },
  ]);
});

test("typeChanged within one kind never says becomes", () => {
  const r = reviewOf(preview([{ type: "typeChanged", path: "tags", from: "text", to: "text" }], { holding: { tags: 4 } }), ctx);
  expect(texts(r.touching)).toEqual([
    "Tags changes shape (one value to a list). 4 posts have a value that doesn't fit; they save again once it's fixed.",
  ]);
  expect(texts(r.touching).join()).not.toMatch(/becomes/);
});

test("optionsChanged with invalid lists example titles as links", () => {
  const p = preview([{ type: "optionsChanged", path: "seo.metaTitle" }], {
    invalid: 2,
    examples: [
      { id: "0193a5b2-aaaa", errors: [{ path: "seo.metaTitle", message: "too long" }] },
      { id: "0193a5b3-bbbb", errors: [{ path: "seo.metaTitle", message: "too long" }] },
    ],
  });
  const r = reviewOf(p, { ...ctx, titles: new Map([["0193a5b2-aaaa", "Hello world"]]) });
  expect(r.touching).toEqual([
    {
      mark: "invalid",
      text: "SEO › Meta title's rules change. 2 posts don't meet them:",
      examples: [
        { id: "0193a5b2-aaaa", title: "Hello world", href: "/admin/collections/posts/0193a5b2-aaaa/" },
        { id: "0193a5b3-bbbb", title: "0193a5b3", href: "/admin/collections/posts/0193a5b3-bbbb/" },
      ],
    },
  ]);
});

test("optionsChanged with nothing invalid names what changed", () => {
  const before = posts([{ name: "price", type: "select", label: "Price", options: ["a"] }]);
  const after = posts([{ name: "price", type: "select", label: "Price (USD)", options: ["a", "b"] }]);
  const r = reviewOf(preview([{ type: "optionsChanged", path: "price" }]), { ...ctx, baseline: before, draft: after });
  // The field reads by its old label here: the line is about what it was.
  expect(r.safe).toEqual([{ mark: "settings", text: "Price: label and options change. No stored values change." }]);
  const f = (more: Record<string, unknown>): Field => ({ name: "x", type: "text", label: "X", ...more });
  expect(optionsWhat(f({}), f({ label: "Y" }))).toBe("label");
  expect(optionsWhat(f({}), f({ admin: { description: "Shown under it" } }))).toBe("help text");
  expect(optionsWhat(f({}), f({ maxLength: 9 }))).toBe("options");
  expect(optionsWhat(f({}), f({ label: "Y", required: true }))).toBe("label and options");
  expect(optionsWhat(f({}), f({ admin: { width: "50%" } }))).toBe("display settings");
});

test("retargeted counts per field", () => {
  const p = preview(
    [
      { type: "retargeted", path: "category", from: "categories", to: "topics" },
      { type: "retargeted", path: "author", from: "users", to: "editors" },
    ],
    { cleared: 4, holding: { category: 2, author: 3 } },
  );
  const r = reviewOf(p, { ...ctx, schemas: [{ slug: "topics", labels: { plural: "Topics" }, fields: [] }] });
  expect(r.touching).toEqual([
    { mark: "retargeted", text: "Category now links to Topics. 2 posts lose a link that no longer fits." },
    { mark: "retargeted", text: "Author now links to Editors. 3 posts lose a link that no longer fits." },
  ]);
});

test("added, layout, settings, permalink, versions, upload, relinked, virtualRemoved, indexes", () => {
  const p = preview(
    [
      { type: "added", path: "score", kind: "number" },
      { type: "layoutChanged" },
      { type: "collectionOptionsChanged" },
      { type: "adminChanged" },
      { type: "urlChanged" },
      { type: "versionsChanged", drafts: [false, true], maxVersions: [0, 10] },
      { type: "uploadChanged", sizes: true, focalPoint: false, removed: false },
      { type: "relinked", path: "author", from: "users", to: "users, editors" },
      { type: "virtualRemoved", path: "excerpt" },
    ],
    { indexes: { create: ["seo.metaTitle (filter)", "seo.metaTitle (unique)"], drop: ["title (filter)"] }, pruned: 3 },
  );
  const r = reviewOf(p, { ...ctx, draft: { ...draft, url: "/blog/{slug}" } });
  expect(r.touching).toEqual([{ mark: "removed", text: "Deletes 3 old versions." }]);
  expect(r.safe).toEqual([
    { mark: "added", text: "Adds Score (Number)." },
    { mark: "layout", text: "Moves fields around the edit screen." },
    { mark: "settings", text: "Changes how posts are listed and linked." },
    { mark: "settings", text: "Changes the permalink to /blog/{slug}." },
    { mark: "settings", text: "Turns on drafts. Each post's draft starts as what's published." },
    { mark: "settings", text: "Makes every image's sizes again (12 files), in the background." },
    { mark: "retargeted", text: "Author can now link to Users, Editors. Existing links are kept." },
    { mark: "removed", text: "Excerpt is removed. It showed a linked value, so nothing stored is lost." },
    { mark: "index", text: "Makes SEO › Meta title faster to filter and sort." },
    { mark: "index", text: "Stops indexing Title." },
  ]);
  const off = reviewOf(
    preview(
      [
        { type: "versionsChanged", drafts: [true, false], maxVersions: [10, 10] },
        { type: "uploadChanged", sizes: false, focalPoint: false, removed: true },
      ],
      { holdingFiles: 5 },
    ),
    ctx,
  );
  expect(texts(off.safe)).toEqual(["Turns off drafts."]);
  expect(texts(off.touching)).toEqual(["Stops holding files. 5 posts lose their file."]);
});

test("a shared block lists each reaching schema", () => {
  const hero = (heading: string): Schema => ({ slug: "hero", kind: "block", fields: [{ name: heading, type: "text", label: "Heading" }] });
  const pages: Schema = { slug: "pages", labels: { singular: "Page", plural: "Pages" }, fields: [{ name: "layout", type: "blocks", blocks: [{ blockRef: "hero" }] }] };
  const part = (n: number) => preview([{ type: "removed", path: "layout.hero.heading", kind: "text" }], { documents: 4, holding: { "layout.hero.heading": n } });
  const p = preview([{ type: "removed", path: "heading", kind: "text" }], { collections: { pages: part(1), posts: part(0) } });
  const r = reviewOf(p, { draft: hero("title"), baseline: hero("heading"), titles: new Map(), schemas: [pages, posts([])] });
  expect(r.parts.map((part) => part.heading)).toEqual(["In Pages:", "In Posts:"]);
  expect(texts(r.parts[0].review.touching)).toEqual(["Layout › Hero › Heading is removed. 1 of 4 pages has one; it's deleted from it."]);
  expect(texts(r.parts[1].review.safe)).toEqual(["Layout › Hero › Heading is removed. None of the 4 posts use it."]);
  expect(r.primary).toBe("Delete Layout › Hero › Heading from 1 page and save");
});

test("duplicates are recognised by code and link to the sorted list", () => {
  const e = new ApiError({ status: 422, title: "Invalid", code: "duplicates", errors: [{ path: "seo.metaTitle", message: "has duplicate values" }] });
  expect(refusalLine(e, ctx)).toEqual({
    mark: "invalid",
    text: "SEO › Meta title can't be unique yet: some posts share a value. Change them first.",
    link: { text: "See them in the list, sorted by SEO › Meta title", href: "/admin/collections/posts/?sort=seo.metaTitle" },
  });
  // The same words without the code are someone else's refusal.
  expect(refusalLine(new ApiError({ status: 422, title: "Invalid", detail: "Nope." }), ctx).text).toBe("Nope.");
  const drafts = new ApiError({ status: 409, title: "Conflict", code: "drafts", detail: "2 documents have unpublished drafts" });
  expect(refusalLine(drafts, ctx).text).toBe("Drafts can't be turned off while posts have unpublished changes. Publish or discard them first.");
  const clash = "upload.filenameCompoundIndex: with this change, documents would share the file names `a.png`";
  expect(refusalLine(new ApiError({ status: 409, title: "Conflict", detail: clash }), ctx).text).toBe(clash);
  // The preview names its duplicates too, before any save is refused.
  const r = reviewOf(preview([{ type: "optionsChanged", path: "title" }], { duplicates: ["title"] }), ctx);
  expect(texts(r.touching)).toEqual(["Title can't be unique yet: some posts share a value. Change them first."]);
});

test("the primary button names the costliest effect", () => {
  const p = preview(
    [
      { type: "removed", path: "excerpt", kind: "textarea" },
      { type: "removed", path: "price", kind: "number" },
    ],
    { holding: { excerpt: 3, price: 1 }, needsConfirmation: true },
  );
  const r = reviewOf(p, ctx);
  expect(r.primary).toBe("Delete Excerpt from 3 posts and save");
  expect(r.confirm).toBe(true);
  const calm = reviewOf(preview([{ type: "layoutChanged" }]), ctx);
  expect(calm.primary).toBe("Save changes");
  expect(calm.confirm).toBe(false);
});

test("plurals use Intl.PluralRules", () => {
  const products = posts([{ name: "category", type: "select", label: "Category" }], { slug: "products", labels: { singular: "Product", plural: "Products" } });
  const r = reviewOf(preview([{ type: "removed", path: "category", kind: "select" }], { documents: 1, holding: { category: 1 } }), {
    ...ctx,
    draft: { ...products, fields: [] },
    baseline: products,
  });
  expect(texts(r.touching)).toEqual(["Category is removed. 1 of 1 products has one; it's deleted from it."]);
  expect(r.primary).toBe("Delete Category from 1 product and save");
  const one = reviewOf(preview([{ type: "typeChanged", path: "rating", from: "text", to: "number" }], { holding: { rating: 1 } }), ctx);
  expect(texts(one.touching)).toEqual(["Rating becomes Number. 1 post has a value that doesn't fit; it saves again once it's fixed."]);
});

test("a content type being created says what it starts with", () => {
  const products: Schema = {
    slug: "products",
    labels: { singular: "Product", plural: "Products" },
    fields: [
      { name: "title", type: "text" },
      { type: "row", fields: [{ name: "price", type: "number" }, { name: "photo", type: "upload", relationTo: "media" }] },
      { name: "category", type: "select" },
    ],
  };
  expect(createLine(products)).toBe("Creates Products with 4 fields.");
  expect(createLine({ ...products, fields: [{ name: "title", type: "text" }] })).toBe("Creates Products with 1 field.");
});

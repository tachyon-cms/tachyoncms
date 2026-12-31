import { expect, test } from "vitest";
import { ApiError } from "#lib/api/errors.ts";
import type { Field, Schema } from "#lib/session.svelte.ts";
import type { Change, Preview } from "./changes.ts";
import { createLine, optionsWhat, refusalLines, reviewOf } from "./review.ts";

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
  { name: "author", type: "relationship", label: "Author", relationTo: "editors" },
  { name: "seo", type: "group", label: "SEO", fields: [{ name: "metaTitle", type: "text", label: "Meta title", maxLength: 60 }] },
  { name: "layout", type: "blocks", label: "Layout", blocks: [] },
  { name: "excerpt", type: "text", label: "Excerpt", virtual: "author.bio" },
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
const humanName = (name: string) => name.charAt(0).toUpperCase() + name.slice(1);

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
  const none = reviewOf(preview([{ type: "removed", path: "layout.hero", kind: "block" }], { holding: { "layout.hero": 0 } }), pages);
  expect(none.touching).toEqual([]);
  expect(none.safe).toEqual([{ mark: "removed", text: "The Hero block is removed from Layout. Nothing uses it." }]);
});

test("a rich text upload node is a collection the field takes files from, not a block", () => {
  const body = (nodes: Record<string, unknown>): Field => ({ name: "body", type: "richText", label: "Body", upload: { collections: nodes } });
  const c = {
    ...ctx,
    baseline: posts([body({ media: { fields: [] } })]),
    draft: posts([body({ docs: {} })]),
    schemas: [{ slug: "media", labels: { plural: "Media" }, fields: [] }, { slug: "docs", labels: { plural: "Documents" }, fields: [] }],
  };
  const p = (n: number) =>
    preview(
      [
        { type: "removed", path: "body.@media", kind: "upload" },
        { type: "added", path: "body.@docs", kind: "upload" },
      ],
      { holding: { "body.@media": n } },
    );
  const r = reviewOf(p(2), c);
  expect(texts(r.touching)).toEqual(["Body no longer takes Media files. 2 posts have one; Body can't be changed in them until those files are taken out."]);
  expect(texts(r.safe)).toEqual(["Body can now take Documents files."]);
  expect(texts(reviewOf(p(0), c).safe)).toEqual(["Body no longer takes Media files. Nothing uses them.", "Body can now take Documents files."]);
  expect(texts(reviewOf(p(1), c).touching)).toEqual(["Body no longer takes Media files. 1 post has one; Body can't be changed in it until that file is taken out."]);
});

test("renamed", () => {
  const r = reviewOf(preview([{ type: "renamed", from: "price", to: "priceUsd" }]), ctx);
  expect(r.touching).toEqual([{ mark: "renamed", text: "Price is renamed to Price (USD). What's in it moves with it." }]);
  // Only the API name changed: the label alone would read "Price is renamed to Price".
  const apiOnly = { ...ctx, draft: posts([{ name: "priceUsd", type: "number", label: "Price" }]) };
  expect(texts(reviewOf(preview([{ type: "renamed", from: "price", to: "priceUsd" }]), apiOnly).touching)).toEqual([
    "The API name of Price changes from price to priceUsd. What's in it moves with it.",
  ]);
});

test("a rename that also changes only the label is said once, by the rename line", () => {
  const both: Change[] = [
    { type: "renamed", from: "price", to: "priceUsd" },
    { type: "optionsChanged", path: "priceUsd" },
  ];
  const r = reviewOf(preview(both), ctx);
  expect(texts(r.touching)).toEqual(["Price is renamed to Price (USD). What's in it moves with it."]);
  expect(r.safe).toEqual([]);
  // More than the label changed: that still has its own line.
  const more = { ...ctx, draft: posts([{ name: "priceUsd", type: "number", label: "Price (USD)", min: 0 }]) };
  // The rename line names the new label, so the other line says only what's left.
  expect(texts(reviewOf(preview(both), more).safe)).toEqual(["Price: options change. No stored values change."]);
  const help = { ...ctx, draft: posts([{ name: "priceUsd", type: "number", label: "Price (USD)", admin: { description: "In US dollars" } }]) };
  const r2 = reviewOf(preview(both), help);
  expect(texts(r2.touching)).toEqual(["Price is renamed to Price (USD). What's in it moves with it."]);
  expect(texts(r2.safe)).toEqual(["Price: help text change. No stored values change."]);
  const display = { ...ctx, draft: posts([{ name: "priceUsd", type: "number", label: "Price (USD)", admin: { width: "50%" } }]) };
  expect(texts(reviewOf(preview(both), display).safe)).toEqual(["Price: display settings change. No stored values change."]);
});

test("typeChanged to another kind", () => {
  const r = reviewOf(preview([{ type: "typeChanged", path: "rating", from: "text", to: "number" }], { invalid: 7, holding: { rating: 3 } }), ctx);
  expect(r.touching).toEqual([
    { mark: "invalid", text: "Rating becomes Number. 3 posts have a value that doesn't fit; they save again once it's fixed." },
  ]);
});

test("typeChanged within one kind never says becomes", () => {
  const r = reviewOf(preview([{ type: "typeChanged", path: "tags", from: "text", to: "text" }], { invalid: 9, holding: { tags: 4 } }), ctx);
  expect(texts(r.touching)).toEqual([
    "Tags changes shape (one value to a list). 4 posts have a value that doesn't fit; they save again once it's fixed.",
  ]);
  expect(texts(r.touching).join()).not.toMatch(/becomes/);
  const none = reviewOf(preview([{ type: "typeChanged", path: "tags", from: "text", to: "text" }], { holding: { tags: 0 } }), ctx);
  expect(texts(none.touching)).toEqual(["Tags changes shape (one value to a list). Every post still fits."]);
});

test("a field turned virtual says its stored values are deleted", () => {
  const p = (n: number) => preview([{ type: "typeChanged", path: "excerpt", from: "textarea", to: "virtual" }], { holding: { excerpt: n }, needsConfirmation: n > 0 });
  const r = reviewOf(p(3), ctx);
  expect(r.touching).toEqual([
    { mark: "removed", text: "Excerpt becomes Value from linked content (virtual), which stores nothing. 3 of 12 posts have a value; it's deleted from them." },
  ]);
  expect(r.primary).toBe("Delete Excerpt from 3 posts and save");
  expect(texts(reviewOf(p(0), ctx).safe)).toEqual(["Excerpt becomes Value from linked content (virtual), which stores nothing. No values are stored in it yet."]);
});

test("optionsChanged with invalid lists example titles as links", () => {
  const p = preview([{ type: "optionsChanged", path: "seo.metaTitle" }], {
    invalid: 3,
    examples: [
      { id: "0193a5b2-aaaa", errors: [{ path: "seo.metaTitle", message: "too long" }] },
      { id: "0193a5b3-bbbb", errors: [{ path: "seo.metaTitle", message: "too long" }] },
      { id: "0193a5b4-cccc", errors: [{ path: "title", message: "required" }] },
    ],
  });
  const r = reviewOf(p, { ...ctx, titles: new Map([["0193a5b2-aaaa", "Hello world"]]) });
  expect(r.touching).toEqual([
    {
      mark: "invalid",
      text: "SEO › Meta title's rules change. 3 posts don't meet them:",
      examples: [
        { id: "0193a5b2-aaaa", title: "Hello world", href: "/admin/collections/posts/0193a5b2-aaaa/" },
        { id: "0193a5b3-bbbb", title: "a5b3bbbb", href: "/admin/collections/posts/0193a5b3-bbbb/" },
      ],
    },
  ]);
});

test("untitled examples made close together still read apart", () => {
  const [a, b] = ["01a273e5-218b-73f4-92b0-e9010993e8db", "01a273e5-2192-77c1-af93-cb08daeefc5d"];
  const p = preview([{ type: "optionsChanged", path: "seo.metaTitle" }], {
    invalid: 2,
    examples: [a, b].map((id) => ({ id, errors: [{ path: "seo.metaTitle", message: "too long" }] })),
  });
  const titles = reviewOf(p, ctx).touching[0].examples!.map((x) => x.title);
  expect(titles).toEqual(["0993e8db", "daeefc5d"]);
});

test("rules that leave block rows invalid, or documents past the examples, still say so", () => {
  const hero = (required: boolean): Schema =>
    posts([{ name: "layout", type: "blocks", label: "Layout", blocks: [{ slug: "hero", labels: { singular: "Hero" }, fields: [{ name: "heading", type: "text", label: "Heading", required }] }] }]);
  const c = { ...ctx, baseline: hero(false), draft: hero(true) };
  const rows = reviewOf(
    preview([{ type: "optionsChanged", path: "layout.hero.heading" }], {
      invalid: 2,
      examples: [{ id: "0193a5b2-aaaa", errors: [{ path: "layout.0.heading", message: "required" }] }],
    }),
    c,
  );
  expect(rows.touching).toEqual([
    {
      mark: "invalid",
      text: "Layout › Hero › Heading's rules change. 2 posts don't meet them:",
      examples: [{ id: "0193a5b2-aaaa", title: "a5b2aaaa", href: "/admin/collections/posts/0193a5b2-aaaa/" }],
    },
  ]);
  expect(rows.safe).toEqual([]);
  const capped = reviewOf(preview([{ type: "optionsChanged", path: "layout.hero.heading" }], { invalid: 9 }), c);
  expect(capped.touching).toEqual([{ mark: "invalid", text: "Layout › Hero › Heading's rules change. 9 posts don't meet them:" }]);
  // A label can't make a value invalid, whatever else is.
  const relabel = posts([{ name: "title", type: "text", label: "Headline" }]);
  const label = reviewOf(preview([{ type: "optionsChanged", path: "title" }], { invalid: 4 }), { ...ctx, draft: relabel });
  expect(texts(label.safe)).toEqual(["Title: label change. No stored values change."]);
  // Examples that cover every invalid document, none of them this field's: it isn't the cause.
  const maxed = posts([{ name: "title", type: "text", label: "Title", maxLength: 9 }]);
  const blameless = reviewOf(
    preview(
      [
        { type: "optionsChanged", path: "title" },
        { type: "typeChanged", path: "rating", from: "text", to: "number" },
      ],
      { invalid: 1, holding: { rating: 1 }, examples: [{ id: "0193a5b2-aaaa", errors: [{ path: "rating", message: "not a number" }] }] },
    ),
    { ...ctx, draft: { ...maxed, fields: [...maxed.fields, { name: "rating", type: "number", label: "Rating" }] } },
  );
  expect(texts(blameless.safe)).toEqual(["Title: options change. No stored values change."]);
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
  // The label with help text or display settings names both.
  expect(optionsWhat(f({}), f({ label: "Y", admin: { description: "Shown under it" } }))).toBe("label and help text");
  expect(optionsWhat(f({}), f({ label: "Y", admin: { width: "50%" } }))).toBe("label and display settings");
  // A block type's labels are its label.
  const b = (singular: string) => ({ slug: "hero", labels: { singular }, fields: [] }) as unknown as Field;
  expect(optionsWhat(b("Hero"), b("Banner"))).toBe("label");
});

test("retargeted counts per field", () => {
  const p = preview(
    [
      { type: "retargeted", path: "category", from: "categories", to: "topics" },
      { type: "retargeted", path: "author", from: "a list of links to users", to: "editors" },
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
      { type: "relinked", path: "author", from: "users", to: "a list of links to users, editors" },
      { type: "virtualRemoved", path: "excerpt" },
    ],
    { indexes: { create: ["seo.metaTitle (filter)", "seo.metaTitle (unique)"], drop: ["title (filter)"] }, pruned: 3 },
  );
  const author: Field = { name: "author", type: "relationship", label: "Author", relationTo: ["users", "editors"], hasMany: true };
  const r = reviewOf(p, { ...ctx, draft: { ...draft, url: "/blog/{slug}", fields: [...draft.fields.filter((f) => f.name !== "author"), author] } });
  expect(r.touching).toEqual([{ mark: "removed", text: "Deletes 3 old versions." }]);
  expect(r.safe).toEqual([
    { mark: "added", text: "Adds Score (Number)." },
    { mark: "layout", text: "Moves fields around the edit screen." },
    { mark: "settings", text: "Changes how posts are listed and linked." },
    { mark: "settings", text: "Changes the permalink to /blog/{slug}." },
    { mark: "settings", text: "Turns on drafts. Each post's draft starts as what's published." },
    { mark: "settings", text: "Makes every image's sizes again (12 files), in the background." },
    { mark: "retargeted", text: "Author now holds a list of links to Users, Editors. Existing links are kept." },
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
  // The block's own diff has no counts: only its parts speak, so nothing says "None use it",
  // and its count-free lines aren't said twice above the parts that say them.
  const added = reviewOf(
    preview([{ type: "added", path: "title", kind: "text" }], { collections: { pages: preview([{ type: "added", path: "layout.hero.title", kind: "text" }], { documents: 4 }) } }),
    { draft: hero("title"), baseline: hero("heading"), titles: new Map(), schemas: [pages] },
  );
  expect(added.touching).toEqual([]);
  expect(added.safe).toEqual([]);
  expect(texts(added.parts[0].review.safe)).toEqual(["Adds Layout › Hero › Heading (Text)."]);
  expect(r.touching).toEqual([]);
  expect(r.safe).toEqual([]);
  const unused = reviewOf(preview([{ type: "removed", path: "heading", kind: "text" }, { type: "added", path: "title", kind: "text" }]), {
    draft: hero("title"),
    baseline: hero("heading"),
    titles: new Map(),
  });
  expect(unused.touching).toEqual([]);
  expect(texts(unused.safe)).toEqual(["Adds Heading (Text).", "Nothing uses this block yet, so no stored content changes."]);
  expect(unused.parts).toEqual([]);
});

test("duplicates are recognised by code and link to the sorted list", () => {
  const e = new ApiError({
    status: 422,
    title: "Invalid",
    code: "duplicates",
    errors: [
      { path: "seo.metaTitle", message: "has duplicate values" },
      { path: "title", message: "has duplicate values" },
    ],
  });
  expect(refusalLines(e, ctx)).toEqual([
    {
      mark: "invalid",
      text: "SEO › Meta title can't be unique yet: some posts share a value. Change them first.",
      link: { text: "See them in the list, sorted by SEO › Meta title", href: "/admin/collections/posts/?sort=seo.metaTitle" },
    },
    {
      mark: "invalid",
      text: "Title can't be unique yet: some posts share a value. Change them first.",
      link: { text: "See them in the list, sorted by Title", href: "/admin/collections/posts/?sort=title" },
    },
  ]);
  // A 422 with errors but no code is someone else's refusal, in its own words.
  const other = new ApiError({ status: 422, title: "Invalid", detail: "Nope.", errors: [{ path: "title", message: "has duplicate values" }] });
  expect(texts(refusalLines(other, ctx))).toEqual(["Nope."]);
  const drafts = new ApiError({ status: 409, title: "Conflict", code: "drafts", detail: "2 documents have unpublished drafts" });
  expect(texts(refusalLines(drafts, ctx))).toEqual(["Drafts can't be turned off while posts have unpublished changes. Publish or discard them first."]);
  // Other 409 codes aren't the drafts refusal.
  expect(texts(refusalLines(new ApiError({ status: 409, title: "Conflict", code: "stale", detail: "stale!" }), ctx))).toEqual(["stale!"]);
  // A create's taken slug names the slug, not the server's words.
  expect(texts(refusalLines(new ApiError({ status: 409, title: "Conflict", code: "taken", detail: "taken!" }), ctx))).toEqual([
    `There's already a content type called ${ctx.draft.slug}.`,
  ]);
  const clash = "upload.filenameCompoundIndex: with this change, documents would share the file names `a.png`";
  expect(texts(refusalLines(new ApiError({ status: 409, title: "Conflict", detail: clash }), ctx))).toEqual([clash]);
  // The preview names its duplicates and clashes too, before any save is refused.
  const r = reviewOf(preview([{ type: "optionsChanged", path: "title" }], { duplicates: ["title"], nameClashes: ["a.png", "b.png"] }), ctx);
  expect(r.touching).toEqual([
    {
      mark: "invalid",
      text: "Title can't be unique yet: some posts share a value. Change them first.",
      link: { text: "See them in the list, sorted by Title", href: "/admin/collections/posts/?sort=title" },
    },
    { mark: "invalid", text: "Some files would share a name: a.png, b.png. Replace or delete the files that share each name first." },
  ]);
  // Either is refused at save, so the review offers none.
  expect(r.refused).toBe(true);
  expect(reviewOf(preview([], { nameClashes: ["a.png"] }), ctx).refused).toBe(true);
  expect(reviewOf(preview([{ type: "optionsChanged", path: "title" }]), ctx).refused).toBe(false);
});

test("the primary button names the costliest effect", () => {
  // The bigger removal wins, wherever it is in the diff.
  const p = preview(
    [
      { type: "removed", path: "price", kind: "number" },
      { type: "removed", path: "excerpt", kind: "textarea" },
    ],
    { holding: { excerpt: 3, price: 1 }, needsConfirmation: true },
  );
  const r = reviewOf(p, ctx);
  expect(r.primary).toBe("Delete Excerpt from 3 posts and save");
  expect(r.confirm).toBe(true);
  const calm = reviewOf(preview([{ type: "layoutChanged" }]), ctx);
  expect(calm.primary).toBe("Save changes");
  expect(calm.confirm).toBe(false);
  // Confirming isn't the same as costing: a retype asks, and deletes nothing.
  const retype = reviewOf(preview([{ type: "typeChanged", path: "rating", from: "text", to: "number" }], { holding: { rating: 2 }, needsConfirmation: true }), ctx);
  expect(retype.primary).toBe("Save changes");
  expect(retype.confirm).toBe(true);
  // Field values cost most, then files, then links, then old versions; then the bigger count.
  const versions: Change = { type: "versionsChanged", drafts: [true, true], maxVersions: [50, 10] };
  const files: Change = { type: "uploadChanged", sizes: false, focalPoint: false, removed: true };
  const links: Change = { type: "retargeted", path: "category", from: "categories", to: "topics" };
  const removal: Change = { type: "removed", path: "excerpt", kind: "textarea" };
  const primary = (changes: Change[]) =>
    reviewOf(preview(changes, { pruned: 30, holdingFiles: 2, holding: { category: 5, excerpt: 1 }, needsConfirmation: true }), ctx).primary;
  expect(primary([versions])).toBe("Delete 30 old versions and save");
  expect(primary([versions, links])).toBe("Clear Category links in 5 posts and save");
  expect(primary([links, files])).toBe("Delete the files of 2 posts and save");
  expect(primary([files, removal, links])).toBe("Delete Excerpt from 1 post and save");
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

test("a link field that changes between one link and a list says so", () => {
  const link = (name: string, relationTo: string | string[], hasMany = false): Field => ({ name, type: "relationship", label: humanName(name), relationTo, hasMany });
  const c = {
    ...ctx,
    baseline: posts([link("related", "posts", true), link("author", "users"), link("topic", "categories")]),
    draft: posts([link("related", "posts"), link("author", ["users", "editors"]), link("topic", "topics", true)]),
    schemas: [posts([]), { slug: "topics", labels: { plural: "Topics" }, fields: [] }],
  };
  const r = reviewOf(
    preview(
      [
        { type: "retargeted", path: "related", from: "a list of links to posts", to: "posts" },
        { type: "relinked", path: "author", from: "users", to: "users, editors" },
        { type: "retargeted", path: "topic", from: "categories", to: "a list of links to topics" },
      ],
      { holding: { related: 2, topic: 1 } },
    ),
    c,
  );
  expect(texts(r.touching)).toEqual([
    "Related now holds one link, to Posts. 2 posts lose links; only the first that still fits is kept.",
    "Topic now holds a list of links to Topics. 1 post loses a link that no longer fits.",
  ]);
  expect(texts(r.safe)).toEqual(["Author can now link to Users, Editors. Existing links are kept."]);
  const one = reviewOf(preview([{ type: "retargeted", path: "related", from: "a list of links to posts", to: "posts" }], { holding: { related: 1 } }), c);
  expect(texts(one.touching)).toEqual(["Related now holds one link, to Posts. 1 post loses links; only the first that still fits is kept."]);
  const none = reviewOf(preview([{ type: "retargeted", path: "related", from: "a list of links to posts", to: "posts" }], { holding: { related: 0 } }), c);
  expect(texts(none.safe)).toEqual(["Related now holds one link, to Posts."]);
});

test("a global is one document, so its sentences carry no count", () => {
  const settings = (fields: Field[], more: Partial<Schema> = {}): Schema => ({ slug: "settings", kind: "global", labels: { singular: "Site settings" }, fields, ...more });
  const body: Field = { name: "body", type: "richText", label: "Body", upload: { collections: { media: {} } } };
  const before = settings([
    { name: "tagline", type: "text", label: "Tagline" },
    { name: "rating", type: "text", label: "Rating" },
    { name: "logo", type: "relationship", label: "Logo", relationTo: "media" },
    { name: "layout", type: "blocks", label: "Layout", blocks: [{ slug: "hero", labels: { singular: "Hero" }, fields: [] }] },
    { name: "title", type: "text", label: "Title" },
    { name: "links", type: "relationship", label: "Links", relationTo: "media", hasMany: true },
    body,
  ]);
  const after = settings([
    { name: "rating", type: "number", label: "Rating" },
    { name: "logo", type: "relationship", label: "Logo", relationTo: "images" },
    { name: "layout", type: "blocks", label: "Layout", blocks: [] },
    { name: "title", type: "text", label: "Title", required: true },
    { name: "tagline2", type: "text", label: "Tagline 2", virtual: "x.y" },
    { name: "links", type: "relationship", label: "Links", relationTo: "media" },
    { ...body, upload: { collections: {} } },
  ]);
  const c = { ...ctx, baseline: before, draft: after, schemas: [{ slug: "images", labels: { plural: "Images" }, fields: [] }] };
  const one = (change: Change, more: Partial<Preview> = {}) => reviewOf(preview([change], { documents: 1, ...more }), c);
  const rows: [Change, Partial<Preview>, string[], string?][] = [
    [{ type: "removed", path: "tagline", kind: "text" }, { holding: { tagline: 1 } }, ["Tagline is removed. Site settings has a value; it's deleted."], "Delete Tagline from Site settings and save"],
    [{ type: "removed", path: "tagline", kind: "text" }, { holding: { tagline: 0 } }, ["Tagline is removed. Site settings doesn't use it."]],
    [{ type: "removed", path: "layout.hero", kind: "block" }, { holding: { "layout.hero": 1 } }, ["The Hero block is removed from Layout. Site settings uses it and won't save until those blocks are taken out."]],
    [{ type: "removed", path: "body.@media", kind: "upload" }, { holding: { "body.@media": 1 } }, ["Body no longer takes Media files. Site settings has one; Body can't be changed there until that file is taken out."]],
    [{ type: "typeChanged", path: "rating", from: "text", to: "number" }, { holding: { rating: 1 } }, ["Rating becomes Number. Site settings has a value that doesn't fit; it saves again once it's fixed."]],
    [{ type: "typeChanged", path: "rating", from: "text", to: "number" }, { holding: { rating: 0 } }, ["Rating becomes Number. Site settings still fits."]],
    [{ type: "optionsChanged", path: "title" }, { invalid: 1 }, ["Title's rules change. Site settings doesn't meet them:"]],
    [{ type: "typeChanged", path: "tagline2", from: "text", to: "virtual" }, { holding: { tagline2: 1 } }, ["Tagline 2 becomes Value from linked content (virtual), which stores nothing. Site settings has a value; it's deleted."], "Delete Tagline 2 from Site settings and save"],
    [{ type: "retargeted", path: "logo", from: "media", to: "images" }, { holding: { logo: 1 } }, ["Logo now links to Images. Site settings loses a link that no longer fits."], "Clear Logo links in Site settings and save"],
    [{ type: "versionsChanged", drafts: [false, true], maxVersions: [0, 0] }, {}, ["Turns on drafts. Site settings' draft starts as what's published."]],
    [{ type: "retargeted", path: "links", from: "a list of links to media", to: "media" }, { holding: { links: 1 } }, ["Links now holds one link, to Media. Site settings loses links; only the first that still fits is kept."], "Clear Links links in Site settings and save"],
    [{ type: "versionsChanged", drafts: [true, true], maxVersions: [10, 20] }, {}, ["Changes how many old versions Site settings keeps."]],
    [{ type: "adminChanged" }, {}, ["Changes how Site settings is shown and linked."]],
  ];
  for (const [change, more, lines, primary] of rows) {
    const r = one(change, more);
    expect([...texts(r.touching), ...texts(r.safe)]).toEqual(lines);
    expect(r.primary).toBe(primary ?? "Save changes");
  }
  const header = { ...c, baseline: settings([], { slug: "header", labels: { singular: "Header" } }), draft: settings([], { slug: "header", labels: { singular: "Header" } }) };
  expect(texts(reviewOf(preview([{ type: "versionsChanged", drafts: [false, true], maxVersions: [0, 0] }]), header).safe)).toEqual([
    "Turns on drafts. Header's draft starts as what's published.",
  ]);
  const drafts = new ApiError({ status: 409, title: "Conflict", code: "drafts" });
  expect(texts(refusalLines(drafts, c))).toEqual(["Drafts can't be turned off while Site settings has unpublished changes. Publish or discard them first."]);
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

test("a lock change gets its own line, and other option changes keep theirs", () => {
  const p = preview([{ type: "collectionOptionsChanged" }]);
  const lines = (lock: Schema["lockDocuments"], was: Schema["lockDocuments"] = undefined) =>
    texts(reviewOf(p, { ...ctx, baseline: { ...baseline, lockDocuments: was }, draft: { ...draft, lockDocuments: lock } }).safe);
  expect(lines(false)).toEqual(["Turns off the warning when someone else is editing posts."]);
  expect(lines(undefined, false)).toEqual(["Turns on the warning when someone else is editing posts."]);
  expect(lines({ duration: 600 })).toEqual(["A lock on posts now lasts 10 minutes."]);
  expect(lines({ duration: 60 })).toEqual(["A lock on posts now lasts 1 minute."]);
  expect(lines(true)).toEqual(["Changes how posts are listed and linked."]);
  expect(lines({ duration: 300 })).toEqual(["Changes how posts are listed and linked."]);
});

test("a global's lock lines name the global", () => {
  const g = (l?: Schema["lockDocuments"]): Schema => ({ slug: "settings", kind: "global", labels: { singular: "Site settings" }, fields: [], lockDocuments: l });
  const p = preview([{ type: "collectionOptionsChanged" }]);
  const run = (l: Schema["lockDocuments"]) => texts(reviewOf(p, { ...ctx, baseline: g(), draft: g(l) }).safe);
  expect(run(false)).toEqual(["Turns off the warning when someone else is editing Site settings."]);
  expect(run({ duration: 900 })).toEqual(["A lock on Site settings now lasts 15 minutes."]);
});

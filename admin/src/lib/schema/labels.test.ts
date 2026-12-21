import { expect, test } from "vitest";
import { fieldLabel, humanise, labelOf } from "./labels.ts";

test("labelOf humanises blog-posts", () =>
  expect(labelOf({ slug: "blog-posts" })).toEqual({ singular: "Blog posts", plural: "Blog posts" }));

test("labelOf takes the schema's labels first", () =>
  expect(labelOf({ slug: "library", labels: { singular: "File", plural: "Library" } })).toEqual({
    singular: "File",
    plural: "Library",
  }));

test("humanise reads underscore runs as the server does", () => {
  // As tachyon-core's `humanise`: split on `_`, drop the empty words, one space between.
  expect(humanise("notes_")).toBe("Notes");
  expect(humanise("blog__posts")).toBe("Blog posts");
});

test("labelOf doesn't guess a singular from the slug, leaving that to the server", () => {
  expect(labelOf({ slug: "notes" }).singular).toBe("Notes");
  expect(labelOf({ slug: "news" }).singular).toBe("News");
  expect(labelOf({ slug: "status" }).singular).toBe("Status");
});

test("labelOf takes plural for a missing singular, and the other way round", () => {
  expect(labelOf({ slug: "x", labels: { plural: "Stories" } })).toEqual({ singular: "Stories", plural: "Stories" });
  expect(labelOf({ slug: "x", labels: { singular: "Story" } })).toEqual({ singular: "Story", plural: "Story" });
});

test("fieldLabel takes label, else humanises the name", () => {
  expect(fieldLabel({ name: "seoTitle" })).toBe("Seo title");
  expect(fieldLabel({ name: "seoTitle", label: "SEO title" })).toBe("SEO title");
});

test("humanise reads snake, kebab and camel case alike", () => {
  expect(humanise("site_name")).toBe("Site name");
  expect(humanise("editor")).toBe("Editor");
});

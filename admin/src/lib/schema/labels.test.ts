import { expect, test } from "vitest";
import { fieldLabel, humanise, labelOf } from "./labels.ts";

test("labelOf humanises blog-posts", () =>
  expect(labelOf({ slug: "blog-posts" })).toEqual({ singular: "Blog post", plural: "Blog posts" }));

test("labelOf takes the schema's labels first", () =>
  expect(labelOf({ slug: "library", labels: { singular: "File", plural: "Library" } })).toEqual({
    singular: "File",
    plural: "Library",
  }));

test("labelOf makes a -ies slug singular", () => expect(labelOf({ slug: "categories" }).singular).toBe("Category"));

test("fieldLabel takes label, else humanises the name", () => {
  expect(fieldLabel({ name: "seoTitle" })).toBe("Seo title");
  expect(fieldLabel({ name: "seoTitle", label: "SEO title" })).toBe("SEO title");
});

test("humanise reads snake, kebab and camel case alike", () => {
  expect(humanise("site_name")).toBe("Site name");
  expect(humanise("editor")).toBe("Editor");
});

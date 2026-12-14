import { afterEach, beforeEach, expect, test, vi } from "vitest";
import type { SchemaEntry } from "#lib/session.svelte.ts";
import { applyStarter } from "./starter.ts";
import { clashes, TEMPLATES } from "./templates.ts";

const fetchMock = vi.fn<typeof fetch>();
beforeEach(() => vi.stubGlobal("fetch", fetchMock));
afterEach(() => {
  fetchMock.mockReset();
  vi.unstubAllGlobals();
});

const entry = (slug: string, builtin = false): SchemaEntry =>
  ({
    id: slug,
    schemaVersion: 1,
    builtin,
    dataOnly: [],
    schema: { slug, fields: [] },
  }) as SchemaEntry;
/** An install made from the Blog starter. */
const blogInstall = () => [
  entry("users", true),
  ...TEMPLATES[0].entries.map((e) => entry(e.slug)),
];
const business = () => TEMPLATES.find((t) => t.id === "business")!;

test("the templates are Blog, Business and Docs", () => {
  expect(TEMPLATES.map((t) => t.id)).toEqual(["blog", "business", "docs"]);
  expect(TEMPLATES[0].entries.map((e) => e.slug)).toEqual([
    "media",
    "categories",
    "pages",
    "posts",
    "site",
  ]);
});

test("clashes are the template's slugs the install already has, sorted", () => {
  expect(clashes(business(), blogInstall())).toEqual([
    "media",
    "pages",
    "site",
  ]);
  expect(clashes(business(), [entry("users", true)])).toEqual([]);
  // Business lists hero before cta; the answer is sorted all the same.
  expect(clashes(business(), [entry("hero"), entry("cta")])).toEqual(["cta", "hero"]);
});

test("a clashing template is refused whole before anything is sent", async () => {
  const seen: string[] = [];
  const result = await applyStarter(
    business().entries,
    (slug, state) => seen.push(`${slug}:${state}`),
    { existing: blogInstall() },
  );
  expect(result).toEqual({
    made: [],
    skipped: [],
    refused: ["media", "pages", "site"],
  });
  expect(fetchMock).toHaveBeenCalledTimes(0);
  expect(seen).toEqual([]);
});

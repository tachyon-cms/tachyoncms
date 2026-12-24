// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
import { flushSync } from "svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session, type SchemaEntry } from "#lib/session.svelte.ts";
import ListPage from "./collections/[slug]/+page.svelte";
import { page } from "./test-page.svelte.ts";

vi.mock("$app/state", async () => ({ page: (await import("./test-page.svelte.ts")).page }));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
const posts: SchemaEntry = {
  id: "posts",
  schemaVersion: 1,
  builtin: false,
  dataOnly: [],
  schema: { slug: "posts", admin: { useAsTitle: "title" }, versions: { drafts: true }, fields: [{ name: "title", type: "text" }] },
};
const at = (search: string) => (page.url = new URL(`https://cms.test/admin/collections/posts/${search}`));

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn(async () => answer({ docs: [], totalDocs: 0 })));
  at("");
  session.schemas = [posts];
  // `Entry` types `fields` through its index signature; the server sends it beside the answers.
  session.access = { collections: { posts: { read: true, readDrafts: true, fields: { title: { read: true } } as never } }, globals: {}, schemas: false, users: false };
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const box = async () => {
  render(ListPage);
  await screen.findByRole("heading", { level: 1 });
  return screen.getByRole("searchbox") as HTMLInputElement;
};

test("a tab, Clear and Back put the box's text back in step with the address", async () => {
  const search = await box();
  search.value = "half typed";
  at("?status=draft"); // a tab
  flushSync();
  expect(search.value).toBe("");
  search.value = "half typed";
  at("?search=cats");
  flushSync();
  expect(search.value).toBe("cats");
  search.value = "cats and dogs";
  at(""); // Clear
  flushSync();
  expect(search.value).toBe("");
  at("?search=cats"); // Back
  flushSync();
  expect(search.value).toBe("cats");
});

test("a role change that re-derives the list, with the address unchanged, leaves typing alone", async () => {
  const search = await box();
  search.value = "half typed";
  // What a D19 reload does: a re-pruned entry and a new access answer, at the same address.
  session.schemas = [{ ...posts, schema: { ...posts.schema, fields: [{ name: "title", type: "text" }, { name: "body", type: "text" }] } }];
  session.access = { ...session.access!, users: true };
  flushSync();
  expect(search.value).toBe("half typed");
});

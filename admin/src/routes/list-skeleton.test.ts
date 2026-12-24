// @vitest-environment jsdom
import { cleanup, render, screen } from "@testing-library/svelte";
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
  schema: { slug: "posts", admin: { useAsTitle: "title" }, fields: [{ name: "title", type: "text" }] },
};
const at = (search: string) => (page.url = new URL(`https://cms.test/admin/collections/posts/${search}`));
// Every request waits until the test lets them through.
let release: () => void = () => {};
const hold = () => {
  const gate = new Promise<void>((done) => (release = done));
  vi.mocked(fetch).mockImplementation(async () => (await gate, answer({ docs: [{ id: "a", title: "Apple" }], totalDocs: 1 })));
};

beforeEach(() => {
  vi.stubGlobal("fetch", vi.fn());
  at("");
  session.schemas = [posts];
  // `Entry` types `fields` through its index signature; the server sends it beside the answers.
  session.access = { collections: { posts: { read: true, fields: { title: { read: true } } as never } }, globals: {}, schemas: false, users: false };
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

const skeleton = () => document.querySelector("main [aria-busy=true]");

test("the list shows its skeleton until the rows come, and not again for a sort of the same list (D20)", async () => {
  hold();
  render(ListPage);
  await screen.findByRole("heading", { level: 1 });
  expect(skeleton()).not.toBeNull();
  expect(skeleton()!.textContent).toContain("Loading…");
  expect(screen.queryByRole("table")).toBeNull();
  release();
  expect(await screen.findByRole("link", { name: "Apple" })).toBeTruthy();
  expect(skeleton()).toBeNull();

  // A sort reads the same list again: the rows stay up meanwhile, with no skeleton.
  hold();
  at("?sort=-title");
  await vi.waitFor(() => expect(vi.mocked(fetch).mock.calls.some((c) => String(c[0]).includes("sort=-title"))).toBe(true));
  expect(skeleton()).toBeNull();
  expect(screen.getByRole("table")).toBeTruthy();
  release();
});

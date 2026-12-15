// @vitest-environment jsdom
import { cleanup, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import ListPage from "./collections/[slug]/+page.svelte";

vi.mock("$app/state", () => ({
  page: { state: {}, params: { slug: "posts" }, url: new URL("https://cms.test/admin/collections/posts/") },
}));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
// `Entry` types `fields` through its index signature; the server sends it beside the answers.
const title = { title: { read: true } } as never;

beforeEach(() => {
  session.schemas = [
    { id: "posts", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "posts", fields: [{ name: "title", type: "text" }] } },
  ] as typeof session.schemas;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) => {
      if (url.endsWith("/mine/access")) return answer({ update: true, delete: true });
      if (url.endsWith("/theirs/access")) return answer({ update: false, delete: false });
      return answer({ docs: [{ id: "mine", title: "Mine" }, { id: "theirs", title: "Theirs" }], totalDocs: 2 });
    }),
  );
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  session.access = null;
});

const row = async (name: string) => (await screen.findByRole("link", { name })).closest("td")!;

test("a post the caller can read but not change offers View, not Edit or Trash", async () => {
  // An Author: update and delete are their own posts only.
  session.access = {
    collections: { posts: { read: true, update: "conditional", delete: "conditional", fields: title } },
    globals: {},
    schemas: false,
    users: false,
  };
  render(ListPage);
  const theirs = within(await row("Theirs"));
  expect(theirs.getByRole("link", { name: "View" }).getAttribute("href")).toBe("/admin/collections/posts/theirs/");
  expect(theirs.queryByRole("link", { name: "Edit" })).toBeNull();
  expect(theirs.queryByRole("button", { name: /Trash/ })).toBeNull();
  const mine = within(await row("Mine"));
  expect(mine.getByRole("link", { name: "Edit" })).toBeTruthy();
  expect(mine.getByRole("button", { name: /Trash/ })).toBeTruthy();
});

test("an Editor's rows are as before, with no answer asked per row", async () => {
  session.access = {
    collections: { posts: { read: true, update: true, delete: true, fields: title } },
    globals: {},
    schemas: false,
    users: false,
  };
  render(ListPage);
  expect(within(await row("Theirs")).getByRole("link", { name: "Edit" })).toBeTruthy();
  expect(vi.mocked(fetch).mock.calls.some((c) => String(c[0]).endsWith("/access"))).toBe(false);
});

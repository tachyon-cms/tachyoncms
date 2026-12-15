// @vitest-environment jsdom
import { cleanup, render, screen, within } from "@testing-library/svelte";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { session } from "#lib/session.svelte.ts";
import Library from "#lib/media/Library.svelte";
import ListPage from "./collections/[slug]/+page.svelte";
import Dashboard from "./+page.svelte";

vi.mock("$app/state", () => ({
  page: { state: {}, params: { slug: "posts" }, url: new URL("https://cms.test/admin/collections/posts/") },
}));
vi.mock("$app/navigation", () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

const answer = (body: unknown) => new Response(JSON.stringify(body), { headers: { "content-type": "application/json" } });
// `Entry` types `fields` through its index signature; the server sends it beside the answers.
const title = { title: { read: true } } as never;
const docs = [
  { id: "mine", title: "Mine", updatedAt: "2026-12-14T10:00:00.000Z" },
  { id: "theirs", title: "Theirs", updatedAt: "2026-12-14T09:00:00.000Z" },
];
const as = (update: true | "conditional") => {
  session.access = {
    collections: { posts: { read: true, update, delete: update, fields: title } },
    globals: {},
    schemas: false,
    users: false,
  };
};
const sent = () => vi.mocked(fetch).mock.calls.map((c) => String(c[0]));

beforeEach(() => {
  session.schemas = [
    { id: "posts", schemaVersion: 1, builtin: false, dataOnly: [], schema: { slug: "posts", fields: [{ name: "title", type: "text" }] } },
  ] as typeof session.schemas;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string) =>
      url.startsWith("/api/posts/access?")
        ? answer({ mine: { update: true, delete: true }, theirs: { update: false, delete: false } })
        : answer({ docs, totalDocs: 2 }),
    ),
  );
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  session.access = null;
});

const row = async (name: string) => (await screen.findByRole("link", { name })).closest("tr")!;

test("a post the caller can read but not change offers View, and no Trash or checkbox", async () => {
  // An Author: update and delete are their own posts only.
  as("conditional");
  render(ListPage);
  const theirs = within(await row("Theirs"));
  expect(theirs.getByRole("link", { name: "View" }).getAttribute("href")).toBe("/admin/collections/posts/theirs/");
  expect(theirs.queryByRole("link", { name: "Edit" })).toBeNull();
  expect(theirs.queryByRole("button", { name: /Trash/ })).toBeNull();
  expect(theirs.queryByRole("checkbox")).toBeNull();
  const mine = within(await row("Mine"));
  expect(mine.getByRole("link", { name: "Edit" })).toBeTruthy();
  expect(mine.getByRole("button", { name: /Trash/ })).toBeTruthy();
  expect(mine.getByRole("checkbox", { name: /Mine/ })).toBeTruthy();
  // One request for the page's answers, not one per row.
  expect(sent().filter((u) => u.includes("/access"))).toEqual(["/api/posts/access?ids=mine,theirs"]);

  // Select this page picks only what can be changed.
  screen.getByRole("checkbox", { name: "Select all on this page" }).click();
  await vi.waitFor(() => expect((screen.getByRole("checkbox", { name: /Mine/ }) as HTMLInputElement).checked).toBe(true));
  expect(screen.getByRole("checkbox", { name: "Select all on this page" })).toHaveProperty("checked", true);
});

test("an Editor's rows are as before, with no answers asked for", async () => {
  as(true);
  render(ListPage);
  const theirs = within(await row("Theirs"));
  expect(theirs.getByRole("link", { name: "Edit" })).toBeTruthy();
  expect(theirs.getByRole("checkbox")).toBeTruthy();
  expect(sent().some((u) => u.includes("/access"))).toBe(false);
});

test("Recently edited marks a post the caller can only view", async () => {
  as("conditional");
  render(Dashboard);
  const theirs = (await screen.findByRole("link", { name: "Theirs" })).closest("li")!;
  expect(theirs.textContent).toContain("View only");
  expect((await screen.findByRole("link", { name: "Mine" })).closest("li")!.textContent).not.toContain("View only");
});

test("the media grid offers no checkbox or Trash on a file the caller can't change", () => {
  const files = [
    { id: "mine", filename: "mine.png" },
    { id: "theirs", filename: "theirs.png" },
  ];
  const own = new Map([
    ["mine", { update: true, delete: true }],
    ["theirs", { update: false, delete: false }],
  ]);
  const schema = { slug: "posts", fields: [], upload: true };
  render(Library, { schema, label: "Media", docs: files, folders: [], folderHref: () => "", mayTrash: true, own, picked: () => false });
  const tile = (name: string) => within(screen.getByRole("link", { name: new RegExp(name) }).closest("li")!);
  expect(tile("theirs.png").queryByRole("checkbox")).toBeNull();
  expect(tile("theirs.png").queryByRole("button", { name: /Trash/ })).toBeNull();
  expect(tile("theirs.png").getByText("View only")).toBeTruthy();
  expect(tile("mine.png").getByRole("checkbox")).toBeTruthy();
  expect(tile("mine.png").getByRole("button", { name: /Trash/ })).toBeTruthy();
});
